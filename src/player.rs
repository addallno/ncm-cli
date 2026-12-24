//! 播放器交互：mpv IPC 歌词同步（unix socket JSON-RPC）
//!
//! mpv 以 `--input-ipc-server=<sock>` 启动后，本模块连接 socket、
//! observe `time-pos` / `playlist-pos`，在 stderr 底行滚动显示当前歌词。
//! 右侧/seek 时 mpv 推送 time-pos 变化，歌词自然跟随。
#[cfg(unix)]
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
#[cfg(unix)]
use std::time::Duration;
#[cfg(unix)]
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as TokioBufReader};
#[cfg(unix)]
use tokio::net::UnixStream;

/// 一首曲目的歌词集（按时间升序）
pub struct LyricTrack {
    pub label: String,
    pub lines: Vec<(f64, String)>,
    /// 曲 id（切曲行查红心集合用）
    pub id: u64,
    /// 喜欢人数（每日推荐/私人FM 自带；歌单来源切曲时经 song_red_count 补取）
    /// 喜欢人数；None=未知（FM/日推来源数据自带 Some，歌单等切曲补取后置 Some 含 0）
    pub like_count: Option<u64>,
    /// like_count 是否已尝试补取且成功（失败不置位：下次切回该曲自动重试）
    pub red_fetched: bool,
    /// 评论总数；None=未知（play.show-comments 开启时切曲补取）
    pub comment_count: Option<u64>,
    /// comment_count 是否已尝试补取且成功（失败不置位，同 red_fetched）
    pub cmt_fetched: bool,
}

/// 播放会话共享红心状态：已收藏曲 id 集合 + 红心歌单 id。
/// play 启动后异步加载（whoami→红心歌单→trackIds 一次拉全量），
/// 切曲行查表显示 ♥（零额外请求）；l 键预判已收藏、收藏成功后就地维护
pub struct LikedCtx {
    pub ids: std::collections::HashSet<u64>,
    /// 红心歌单 id（收藏/取消操作复用，免每次 whoami+user_playlists）
    pub red_pid: Option<u64>,
    /// 红心集合是否加载完成（红心歌单播放模式下未加载完先按已收藏显示 ♥，
    /// 避免用 `\` 占位误导用户；加载完成后按集合精确判断）
    pub loaded: bool,
}
pub type SharedLiked = std::sync::Arc<std::sync::RwLock<LikedCtx>>;

/// 切曲行显示配置：符号与 ♥ 门控（main 读 config 后传入，player 不依赖 config 模块）
pub struct DisplayCfg {
    /// 「我已收藏」标记符号（默认 ♥）
    pub heart_sym: String,
    /// 喜欢人数前缀符号（默认 *）
    pub heat_sym: String,
    /// 是否显示「我已收藏」（play.show-liked 门控）
    pub show_heart: bool,
    /// 当前是否在播红心歌单（集合未加载完时先按已收藏显示 ♥，而非 `\` 占位）
    pub in_loves: bool,
    /// 状态栏是否显示评论总数（play.show-comments，默认关）
    pub show_comments: bool,
}

/// 快捷请求类型（键盘接管键触发）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Quick {
    Download,
    Like,
    Unlike,
    Trash,
}

/// 快捷请求队列：(类型, 曲 id, 标签)。
/// 按键瞬间经 IPC 锁定当时正在播放的曲目——若只记"按键计数"等 guard 轮询
/// 再取 playlist-pos，2 秒窗口内切曲会把别的歌（如下一首）下载/收藏错
pub static QUICK_REQS: std::sync::Mutex<Vec<(Quick, u64, String)>> =
    std::sync::Mutex::new(Vec::new());

/// 用户经 q/Ctrl+C 主动退出播放：置位后 mpv 退出不再自动重试（异常退出才重试）
pub static USER_QUIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// nav 变更唤醒：key_reader push 目标位后立即通知 guard 消费，免等 2s 轮询
///（否则反馈「下一曲」秒出、实际切曲延迟 2~4s，用户以为按键无效果）
pub static NAV_NOTIFY: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);

/// 导航/队列操作指令（stdin 键盘 → guard 消费）：
/// Goto = < > 跳转目标位；ShuffleTail = Tab 切随机模式后洗牌未播尾部并
/// 重建 mpv 尾部（guard 是唯一结构写者，键盘线程只发信号）
#[derive(Clone, Copy, Debug)]
pub enum NavCmd {
    /// 跳转到指定索引：目标链接不新鲜（未在 TTL 内取过址）时按键线程不直跳，
    /// 交 guard 先 refresh_entry 刷链再定位（120 修复——m1191 删 Goto 后
    /// 窗口外目标播旧链 403）；新鲜目标仍由按键线程直跳（m1191 提速保留）
    Goto(usize),
    /// 洗牌尾部重建（S/Tab 切随机生效时；< > 直跳已挪按键线程，m1191）
    ShuffleTail,
    /// 跨心动边界（Tab 切入/切出）：guard 暂存原列表待播（entering=true）或
    /// 恢复原列表（false），丢弃 intelligence 未播推荐（106-B1/B2）
    HeartSwitch { entering: bool },
}

/// 播放模式循环轴（m1187-m1190 拍板：两轴拆分，heart 归入 cycle 第 4 态——
/// 心动是内容源（intelligence 换歌流），原先混在随机/循环的六模式单序列里是
/// 冲突根源）：Tab 键循环 顺序→列表循环→单曲循环→心动→顺序…；**默认顺序播放**
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cycle {
    Sequential,
    ListLoop,
    SingleLoop,
    Heart,
}

impl Cycle {
    /// Tab 循环顺序（拍板）：顺序 → 列表循环 → 单曲循环 → 心动 → 顺序
    pub fn next(self) -> Self {
        match self {
            Self::Sequential => Self::ListLoop,
            Self::ListLoop => Self::SingleLoop,
            Self::SingleLoop => Self::Heart,
            Self::Heart => Self::Sequential,
        }
    }
    /// toast/日志显示名（cycle 单独名）
    #[allow(dead_code)] // PlayState::name 组合显示覆盖日常；保留供单测与日志按轴打印
    pub fn name(self) -> &'static str {
        match self {
            Self::Sequential => "顺序播放",
            Self::ListLoop => "列表循环",
            Self::SingleLoop => "单曲循环",
            Self::Heart => "心动模式",
        }
    }
    /// config/-T 第一段键值（kebab-case，与 help 文案一致）
    pub fn key(self) -> &'static str {
        match self {
            Self::Sequential => "sequential",
            Self::ListLoop => "list-loop",
            Self::SingleLoop => "single-loop",
            Self::Heart => "heart",
        }
    }
    /// 解析 cycle 键值；未知返回 None（调用方回退默认）
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sequential" => Some(Self::Sequential),
            "list-loop" => Some(Self::ListLoop),
            "single-loop" => Some(Self::SingleLoop),
            "heart" => Some(Self::Heart),
            _ => None,
        }
    }
    /// `shuffle` 维是否被循环轴接受：仅顺序/列表循环（0.4.9 拍板）。
    /// `effective_shuffle`（含 shuffle 旧值兼容）与 S 键拒绝判定共用此真值表（106-R1）。
    pub fn supports_shuffle(self) -> bool {
        matches!(self, Self::Sequential | Self::ListLoop)
    }
}

/// 两轴组合态（存储与下发的唯一真值）：cycle 循环轴 × shuffle 随机轴。
/// mpv 侧只承担循环语义（loop-playlist/loop-file），随机一律 ncm 侧洗牌
///（#26 根因：mpv shuffle 会重排它自己的 playlist 数组致索引错位）；
/// 心动模式数据源由 feed 层按 cycle 分流（intelligence 接口）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PlayState {
    pub cycle: Cycle,
    pub shuffle: bool,
}

impl Default for PlayState {
    /// 默认顺序播放（人打开播放器的预期是按列表顺序放，#27 拍板）
    fn default() -> Self {
        Self::new(Cycle::Sequential, false)
    }
}

impl PlayState {
    pub const fn new(cycle: Cycle, shuffle: bool) -> Self {
        Self { cycle, shuffle }
    }
    /// shuffle 是否真正生效：心动/单曲循环下**保留但不生效**（intelligence 流
    /// 与 loop-file 吃掉随机语义，按 S 提示无效）
    pub fn effective_shuffle(self) -> bool {
        self.shuffle && self.cycle.supports_shuffle()
    }
    /// Tab 切循环轴（保留 shuffle 态）
    pub fn next_cycle(self) -> Self {
        Self {
            cycle: self.cycle.next(),
            shuffle: self.shuffle,
        }
    }
    /// toast/日志显示名：随机可生效的组合沿用旧名（随机播放/随机循环），无效态仅 cycle 名
    pub fn name(self) -> &'static str {
        match (self.cycle, self.effective_shuffle()) {
            (Cycle::Sequential, false) => "顺序播放",
            (Cycle::Sequential, true) => "随机播放",
            (Cycle::ListLoop, false) => "列表循环",
            (Cycle::ListLoop, true) => "随机循环",
            (Cycle::SingleLoop, _) => "单曲循环",
            (Cycle::Heart, _) => "心动模式",
        }
    }
    /// config/-T 序列化：`cycle[,shuffle]`（单测往返与后续 config 回写用）
    #[allow(dead_code)] // 当前仅单测调用；config 回写场景接入时自然启用
    pub fn key(self) -> String {
        if self.shuffle {
            format!("{},shuffle", self.cycle.key())
        } else {
            self.cycle.key().to_string()
        }
    }
    /// 解析 -T/config 值：
    /// - 新格式 `cycle[,shuffle]`，第二段 `shuffle`|`no-shuffle`（最多两段）
    /// - 心动起始曲 `heart:KEY`（KEY=歌 id 或只在我喜欢列表内搜索的关键词，
    ///   m1200；KEY 由 `heart_key` 另抽，不进两轴状态）
    /// - 旧六值兼容（0.4.9 及以前）：`shuffle`→(顺序,真)、`random-loop`→(列表循环,真)，
    ///   `sequential`/`list-loop`/`single-loop`/`heart` 走 cycle 解析（shuffle=假）
    ///
    /// 未知返回 None（调用方回退默认）
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        match s {
            "shuffle" => return Some(Self::new(Cycle::Sequential, true)),
            "random-loop" => return Some(Self::new(Cycle::ListLoop, true)),
            _ => {}
        }
        let mut it = s.split(',').map(str::trim);
        let first = it.next()?;
        let cycle = if first.starts_with("heart:") {
            Cycle::Heart // 心动起始曲 key 段（m1200）
        } else {
            Cycle::parse(first)?
        };
        let shuffle = match it.next() {
            None => false,
            Some("shuffle") => true,
            Some("no-shuffle") | Some("normal") => false,
            Some(_) => return None,
        };
        if it.next().is_some() {
            return None; // 最多两段
        }
        Some(Self::new(cycle, shuffle))
    }
    /// 从 -T/config 值抽心动起始曲 key（`heart:KEY[,shuffle]`）；
    /// 无 KEY（纯 `heart`）返回 None——启动时回退列表首曲
    pub fn heart_key(s: &str) -> Option<String> {
        let first = s.split(',').next()?.trim();
        first
            .strip_prefix("heart:")
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
    }
    /// mpv 三属性（启动参数与运行期 set_property 共用；值 = mpv 认的字面量）
    pub fn props(self) -> [(&'static str, &'static str); 3] {
        // shuffle 恒 no（#26 根因）：mpv shuffle 会重排它自己的 playlist 数组，
        // ncm 的 ts[pos] 索引与 mpv 数组从此不同序 → 显示/续入/对账全面错位
        //（0.4.6 实测：启动即重排，显示列表第一项实际播别的）。
        // 随机一律 ncm 侧洗牌（入队 shuffle + ShuffleTail 重建尾部），
        // mpv 只承担循环语义；随机循环与列表循环的 mpv 属性相同，
        // 区别在 ncm 侧是否洗牌
        let (lp, lf) = match self.cycle {
            Cycle::ListLoop => ("inf", "no"),
            Cycle::SingleLoop => ("no", "inf"),
            // 随机（顺序+shuffle）同样回卷：否则队尾即 mpv 退出、ncm 跟退，
            // 用户开随机期望无限播（m1217 退出审计 S3「随机播几十首莫名退出」）
            Cycle::Sequential if self.effective_shuffle() => ("inf", "no"),
            Cycle::Sequential | Cycle::Heart => ("no", "no"),
        };
        [("shuffle", "no"), ("loop-playlist", lp), ("loop-file", lf)]
    }
    /// 列表尾回卷语义（Tab 光标定位 / 尾音判定 / `--keep-open` 共用真值表，106-R2）。
    /// 从 `props()` 同源派生：`loop-playlist=inf` ⟺ 旧 `cycle==ListLoop || effective_shuffle`
    ///（cycle×shuffle 全部 8 组合下两式恒等，见单测 `wraps_around_matches_legacy`）。
    pub fn wraps_around(self) -> bool {
        self.props()
            .iter()
            .any(|&(k, v)| k == "loop-playlist" && v == "inf")
    }
    /// 按键边界回卷决策（106-B5 拍板：回卷语义下 `<`/`>` 队首队尾由 ncm 接管跳另一端）。
    /// 仅「纯顺序播放」（非 shuffle 的 Sequential）保持 mpv weak 停尾语义；
    /// 列表循环/单曲循环/心动/顺序+随机均回卷——列表循环队尾不回卷与单曲循环
    /// 队尾卡死是审计点名的两处症状。
    pub fn edge_wrap(self) -> bool {
        self.wraps_around() || self.cycle != Cycle::Sequential
    }
    /// 进入「随机生效」态的迁移判据（106-R3：Tab/S 两处 ShuffleTail 触发共用——
    /// 仅从「无效/关」迁到「生效」才洗尾，切回再切到不重洗已洗的尾部）。
    pub fn enters_shuffle(self, before: Self) -> bool {
        !before.effective_shuffle() && self.effective_shuffle()
    }
}

/// 当前播放状态：Tab/S（overlay stdin 线程）写、feed/guard 读、启动初始化写
pub static PLAY_STATE: std::sync::LazyLock<std::sync::RwLock<PlayState>> =
    std::sync::LazyLock::new(|| std::sync::RwLock::new(PlayState::default()));

/// 当前列表是否「我喜欢的音乐」（启动时置位；心动模式仅此列表可开，m1200）
static IS_LOVES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 心动起始曲 id（启动时按 heart:KEY 或列表首曲定；guard 续入固定用它做种子——
/// 网易云心动按进入时的起始曲做偏向推荐，不随当前曲漂移，m1200）
static HEART_SEED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 「我喜欢的音乐」歌单 id（intelligence 接口必选 playlistId，m1200 探针实测）
static HEART_PID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 置位当前列表是否我喜欢（启动时调用）
pub fn set_loves(v: bool) {
    IS_LOVES.store(v, std::sync::atomic::Ordering::Relaxed);
}
/// 当前列表是否「我喜欢的音乐」（Tab 切心动前校验用）
pub fn is_loves() -> bool {
    IS_LOVES.load(std::sync::atomic::Ordering::Relaxed)
}
/// 设置心动种子曲与我喜欢歌单 id（启动时调用）
pub fn set_heart(seed: u64, pid: u64) {
    HEART_SEED.store(seed, std::sync::atomic::Ordering::Relaxed);
    HEART_PID.store(pid, std::sync::atomic::Ordering::Relaxed);
}
/// 心动种子曲 id（0=未初始化，guard 据此拒绝推荐）
pub fn heart_seed() -> u64 {
    HEART_SEED.load(std::sync::atomic::Ordering::Relaxed)
}
/// 我喜欢歌单 id（0=未初始化）
pub fn heart_pid() -> u64 {
    HEART_PID.load(std::sync::atomic::Ordering::Relaxed)
}

/// 读当前播放状态（锁中毒回退顺序播放）
pub fn play_state() -> PlayState {
    *PLAY_STATE.read().unwrap_or_else(|e| e.into_inner())
}

/// 设置当前播放状态（锁中毒按写入值恢复）
pub fn set_play_state(st: PlayState) {
    *PLAY_STATE.write().unwrap_or_else(|e| e.into_inner()) = st;
}

/// 把模式三属性下发给 mpv（运行期 Tab/S 切换用；启动初始值走命令行参数免时序竞态）。
/// cfg(unix)：内部走 ipc_send（unix-only），与 stdin 键盘接管同域
#[cfg(unix)]
pub async fn apply_play_mode(sock: &Path, st: PlayState, req_id: &mut u64) {
    for (k, v) in st.props() {
        *req_id += 1;
        let cmd = serde_json::json!({ "command": ["set_property", k, v] }).to_string();
        if let Err(e) = ipc_send(sock, &cmd).await {
            // 吞错会让 Tab 后 mpv 属性悄悄不同步（106-B4）：记日志便于排查
            crate::log::warn("ipc", &format!("apply_play_mode {k}={v} 失败: {e}"));
        }
    }
}

/// 终端 raw 模式守卫：播放期关掉内核回显与规范模式（字符不再被回显、无需等回车），
/// ISIG 一并关（Ctrl+C 作为字节交给键盘接管走优雅退出，Drop 恢复 termios）；
/// Drop（含 panic 路径）恢复原设置
#[cfg(unix)]
pub struct RawGuard {
    fd: i32,
    orig: libc::termios,
}

#[cfg(unix)]
impl RawGuard {
    /// stdin 非 TTY（管道/重定向）返回 None，此时不启用键盘接管
    pub fn enable() -> Option<Self> {
        unsafe {
            let fd = libc::STDIN_FILENO;
            if libc::isatty(fd) == 0 {
                return None;
            }
            let mut orig = std::mem::MaybeUninit::<libc::termios>::uninit();
            if libc::tcgetattr(fd, orig.as_mut_ptr()) != 0 {
                return None;
            }
            let orig = orig.assume_init();
            let mut raw = orig;
            libc::cfmakeraw(&mut raw);
            if libc::tcsetattr(fd, libc::TCSANOW, &raw) != 0 {
                return None;
            }
            Some(Self { fd, orig })
        }
    }
}

#[cfg(unix)]
impl Drop for RawGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig);
        }
    }
}

/// 播放期键盘接管：mpv 的 terminal input 在当前环境不初始化（不读 tty、不设 raw，
/// 键入字符仅被内核回显后遭歌词 overlay 擦除），故由 ncm 独占 stdin（raw+noecho），
/// 按键映射为 mpv IPC 命令；mpv 侧配 --input-terminal=no 禁自读，防恢复后双端抢键。
/// 调用前须先 RawGuard::enable（读到的字节是 raw 模式才不等回车、不回显）
#[cfg(unix)]
/// 目标直链是否新鲜：TTL（300s，与 guard refresh_entry 的 TTL 判据同源）
/// 内取过址即新鲜——< > 按键线程据此决定直跳（快）还是交 Goto 刷链（120）
pub fn link_fresh(
    fetched: &std::sync::Mutex<std::collections::HashMap<u64, std::time::Instant>>,
    id: u64,
) -> bool {
    fetched
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .map(|t| t.elapsed() < std::time::Duration::from_secs(300))
        .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)] // 8 参：直链时间戳共享表为 120 修复新增
pub fn spawn_key_reader(
    sock: std::path::PathBuf,
    dl_key: String,
    like_key: String,
    unlike_key: String,
    trash_key: String,
    queue: std::sync::Arc<std::sync::RwLock<Vec<(u64, String, u64)>>>,
    nav: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<NavCmd>>>,
    // 直链取址时间戳（与 guard refresh_entry TTL 判据同源）：< > 目标在此
    // TTL 内取过址=新鲜直跳，否则交 Goto 刷链（120：防回退播过期链 403）
    fetched: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<u64, std::time::Instant>>>,
) -> tokio::task::JoinHandle<()> {
    use tokio::io::AsyncReadExt;
    tokio::spawn(async move {
        let mut req_id: u64 = 50_000;
        let dl = dl_key.as_bytes().first().copied();
        let lk = like_key.as_bytes().first().copied();
        let ul = unlike_key.as_bytes().first().copied();
        let tk = trash_key.as_bytes().first().copied();
        let mut stdin = tokio::io::stdin();
        let mut buf = [0u8; 1];
        loop {
            match stdin.read(&mut buf).await {
                Ok(0) | Err(_) => return, // EOF/读错：stdin 断开，结束接管
                Ok(_) => {}
            }
            let b = buf[0];
            // ESC 序列（方向键 CSI/SS3、含修饰的变体）：100ms 窗口累积读到终结符
            // A/B/C/D 即映射 mpv 方向键名；超时/不匹配（单按 ESC 等）丢弃
            if b == 0x1b {
                let mut seq: Vec<u8> = Vec::new();
                let mut slot = 0u8;
                while seq.len() < 8 {
                    match tokio::time::timeout(
                        Duration::from_millis(100),
                        stdin.read(std::slice::from_mut(&mut slot)),
                    )
                    .await
                    {
                        Ok(Ok(1)) => {
                            seq.push(slot);
                            if matches!(slot, b'A' | b'B' | b'C' | b'D') {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
                let key = match seq.last() {
                    Some(b'A') => "UP",
                    Some(b'B') => "DOWN",
                    Some(b'C') => "RIGHT",
                    Some(b'D') => "LEFT",
                    _ => continue,
                };
                let cmd = serde_json::json!({ "command": ["keypress", key] }).to_string();
                let _ = ipc_send(&sock, &cmd).await;
                continue;
            }
            match b {
                b'\t' => {
                    // Tab 切循环轴（m1187 拍板）：顺序→列表循环→单曲循环→心动→…
                    let before = play_state();
                    let st = before.next_cycle();
                    // 心动仅「我喜欢的音乐」可开（m1200：官方接口对其他歌单一律拒绝）
                    if st.cycle == Cycle::Heart && !is_loves() {
                        feedback("心动模式仅支持「我喜欢的音乐」歌单");
                        continue;
                    }
                    set_play_state(st);
                    apply_play_mode(&sock, st, &mut req_id).await;
                    // 跨心动边界：切入时 guard 暂存原列表待播、切出时恢复
                    //（106-B1/B2：不再静默清空 pending，可逆）
                    if before.cycle != Cycle::Heart && st.cycle == Cycle::Heart {
                        nav.lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push_back(NavCmd::HeartSwitch { entering: true });
                        NAV_NOTIFY.notify_one();
                    } else if before.cycle == Cycle::Heart && st.cycle != Cycle::Heart {
                        nav.lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push_back(NavCmd::HeartSwitch { entering: false });
                        NAV_NOTIFY.notify_one();
                    }
                    // shuffle 从「无效/关」→「生效」的边界才洗尾部（mpv shuffle 恒
                    // no #26，随机由 ncm 侧洗牌重建 mpv 尾部同序）；不像旧版每次
                    // 进随机态都重洗——切回再切到不打乱已洗的尾部（106-R3 判据共用）
                    if st.enters_shuffle(before) {
                        nav.lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push_back(NavCmd::ShuffleTail);
                        NAV_NOTIFY.notify_one();
                    }
                    crate::log::info("key", &format!("Tab 循环轴 → {}", st.cycle.key()));
                    feedback(format!("模式 · {}", st.name()));
                }
                b'S' => {
                    // S 随机开关（m1187 拍板：与循环轴独立的第二快捷键）
                    let before = play_state();
                    if !before.cycle.supports_shuffle() {
                        // 心动/单曲循环下 shuffle 保留但不生效，按键只提示不翻转；
                        // 文案按 cycle 区分（106-B6）：用户需知道是哪个轴拒绝了随机
                        feedback(if before.cycle == Cycle::Heart {
                            "心动模式下随机无效（推荐流自带随机）"
                        } else {
                            "单曲循环下随机无效"
                        });
                        continue;
                    }
                    let st = PlayState::new(before.cycle, !before.shuffle);
                    set_play_state(st);
                    apply_play_mode(&sock, st, &mut req_id).await;
                    if st.enters_shuffle(before) {
                        nav.lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push_back(NavCmd::ShuffleTail);
                        NAV_NOTIFY.notify_one();
                    }
                    crate::log::info(
                        "key",
                        &format!("S 随机 → {}", if st.shuffle { "开" } else { "关" }),
                    );
                    feedback(format!("随机{}", if st.shuffle { "开" } else { "关" }));
                }
                b' ' => {
                    req_id += 1;
                    let paused = ipc_get(&sock, "pause", req_id)
                        .await
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let nv = !paused;
                    let _ = ipc_send(
                        &sock,
                        &format!(r#"{{"command":["set_property","pause",{nv}]}}"#),
                    )
                    .await;
                    feedback(if nv { "▷ 已暂停" } else { "▶ 播放中" });
                }
                b'<' => {
                    // 回退键不直接转发 mpv keypress（mpv 沿失效项一路向上跳过
                    // 直到回卷全单）。pos 与 playlist-count 同连接批量取（106-D9：
                    // 判位与判尾同源 mpv 实况）。目标链新鲜（TTL 内取过址）→
                    // 按键线程直跳（m1191 提速保留）；不新鲜/索引失步 →
                    // NavCmd::Goto 交 guard 先刷链再定位（120：m1191 删 Goto 后
                    // 窗口外目标播旧链 403——回卷跨端、连按退远、保鲜轮拖延均踩）
                    let batch = req_id;
                    req_id += 2;
                    let mut q =
                        ipc_get_many(&sock, &["playlist-pos", "playlist-count"], batch).await;
                    let pos = q[0].take().and_then(|v| v.as_i64());
                    let mcount = q[1].take().and_then(|v| v.as_i64()).unwrap_or(0);
                    let target: Option<i64> = match pos {
                        Some(p) if p > 0 => Some(p - 1),
                        // 队首（106-B5 拍板）：回卷语义下接管跳队尾；
                        // 纯顺序或单曲队列保持 mpv weak
                        Some(0) if play_state().edge_wrap() && mcount > 1 => Some(mcount - 1),
                        // 位置未知或非回卷：交回 mpv 默认行为
                        _ => None,
                    };
                    match target {
                        Some(t) => {
                            // 目标 id 经 ncm queue 取（mpv/ncm 失步时 id 拿不到
                            // 按不新鲜走 Goto，由 guard 对账校准）
                            let id = queue
                                .read()
                                .unwrap_or_else(|e| e.into_inner())
                                .get(t as usize)
                                .map(|(id, _, _)| *id);
                            let fresh = id.map(|id| link_fresh(&fetched, id)).unwrap_or(false);
                            let wrapped = pos == Some(0); // 0→队尾回卷臂
                            let tag = if wrapped { "（回卷）" } else { "" };
                            if fresh {
                                crate::log::info(
                                    "key",
                                    &format!("◀ 回退 {p}→{t}{tag}", p = pos.unwrap()),
                                );
                                feedback_hold("◀ 回退"); // hold：歌切过去才淡出（m0133）
                                let cmd = serde_json::json!({
                                    "command": ["playlist-play-index", t]
                                })
                                .to_string();
                                if ipc_send(&sock, &cmd).await.is_ok() {
                                    // 指令送达即淡出（与 guard Goto 成功路径同语义）
                                    feedback_clear_hold();
                                }
                                // 发送失败不回退 mpv：guard 下轮读到未变 pos
                                // 自然继续，罕见漂移由对账校准
                            } else {
                                crate::log::info(
                                    "key",
                                    &format!("◀ 回退 →goto {t}{tag}（链不新鲜，交 guard 刷链）"),
                                );
                                feedback_hold("◀ 回退"); // guard 刷完跳了才淡出
                                nav.lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .push_back(NavCmd::Goto(t as usize));
                                NAV_NOTIFY.notify_one();
                            }
                        }
                        None => {
                            let cmd = serde_json::json!({"command": ["keypress", "<"]}).to_string();
                            let _ = ipc_send(&sock, &cmd).await;
                        }
                    }
                }
                b'>' => {
                    // 下一首同样接管（与 < 对称）：直接转发会让 mpv playlist-next
                    // 播未保鲜的过期直链（403 失败致队列错乱）。pos/count 同连接
                    // 批量取（106-D9 同源）。目标新鲜 → 按键线程直跳（m1191 提速
                    // 保留）；不新鲜 → NavCmd::Goto 交 guard 先刷链再定位（120）
                    let batch = req_id;
                    req_id += 2;
                    let mut q =
                        ipc_get_many(&sock, &["playlist-pos", "playlist-count"], batch).await;
                    let pos = q[0].take().and_then(|v| v.as_i64());
                    let mcount = q[1].take().and_then(|v| v.as_i64()).unwrap_or(0);
                    let target: Option<i64> = match pos {
                        Some(p) if p >= 0 && p + 1 < mcount => Some(p + 1),
                        // 队尾（106-B5 拍板）：回卷语义下接管回卷队首；
                        // 纯顺序或单曲队列保持 mpv weak
                        Some(p) if p >= 0 && mcount > 1 && play_state().edge_wrap() => Some(0),
                        // 位置未知或非回卷：交回 mpv 默认行为
                        _ => None,
                    };
                    match target {
                        Some(t) => {
                            let id = queue
                                .read()
                                .unwrap_or_else(|e| e.into_inner())
                                .get(t as usize)
                                .map(|(id, _, _)| *id);
                            let fresh = id.map(|id| link_fresh(&fetched, id)).unwrap_or(false);
                            // p>0 时 t=0 只可能是回卷臂（正常臂 t=p+1≥1）
                            let wrapped = t == 0 && pos.map(|p| p > 0).unwrap_or(false);
                            let tag = if wrapped { "（回卷）" } else { "" };
                            if fresh {
                                crate::log::info(
                                    "key",
                                    &format!("▶ 下一曲 {p}→{t}{tag}", p = pos.unwrap_or(-1)),
                                );
                                feedback_hold("▶ 下一曲"); // hold：歌切过去才淡出（m0133）
                                let cmd = serde_json::json!({
                                    "command": ["playlist-play-index", t]
                                })
                                .to_string();
                                if ipc_send(&sock, &cmd).await.is_ok() {
                                    // 指令送达即淡出（与 guard Goto 成功路径同语义）
                                    feedback_clear_hold();
                                }
                                // 发送失败不回退 mpv：guard 下轮读到未变 pos
                                // 自然继续，罕见漂移由对账校准
                            } else {
                                crate::log::info(
                                    "key",
                                    &format!("▶ 下一曲 →goto {t}{tag}（链不新鲜，交 guard 刷链）"),
                                );
                                feedback_hold("▶ 下一曲");
                                nav.lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .push_back(NavCmd::Goto(t as usize));
                                NAV_NOTIFY.notify_one();
                            }
                        }
                        None => {
                            let cmd = serde_json::json!({"command": ["keypress", ">"]}).to_string();
                            let _ = ipc_send(&sock, &cmd).await;
                        }
                    }
                }
                b'9' | b'0' | b'*' | b'/' => {
                    // 与 mpv 默认一致：9/`/` 减、0/`*` 加；只发 IPC 不自报，
                    // 音量 toast 由事件循环 observe volume 统一出口（防双 toast）
                    let step = if b == b'9' || b == b'/' { -2 } else { 2 };
                    let _ = ipc_add_volume(&sock, step).await;
                }
                b'?' => {
                    // 完整键位帮助：清底行后打到滚动区，随后 overlay 重画恢复底行
                    let _g = canvas_lock();
                    clear_overlay_rows_locked();
                    eprintln!(
                        "{}",
                        crate::ui::dim(
                            "键位: 空格 暂停 · 0/9/*/ 音量 · ←/→ 快退快进 · </> 上/下曲 · ,/. 微调 · Tab 循环轴 · S 随机 · m 静音 · f 全屏 · d 下载 · l 收藏 · u 取消 · t 踩 · q 退出"
                        )
                    );
                    CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                0x03 | b'q' => {
                    // Ctrl+C（raw 下 ISIG 已关，字节直达）与 q：经 IPC 优雅退出，
                    // 主流程 wait 返回后 Drop 恢复 termios 并收尾；
                    // socket 未就绪（mpv 启动中）时重试 ~5s，防键被吞后退不出去
                    USER_QUIT.store(true, std::sync::atomic::Ordering::Relaxed);
                    for _ in 0..20 {
                        if ipc_send(&sock, r#"{"command":["quit"]}"#).await.is_ok() {
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    return;
                }
                _ if dl.is_some_and(|k| k == b)
                    || lk.is_some_and(|k| k == b)
                    || ul.is_some_and(|k| k == b)
                    || tk.is_some_and(|k| k == b) =>
                {
                    // 按下瞬间取 playlist-pos 锁定曲目（防后续切曲错位）
                    // 同键配置多动作时优先级 d > l > u > t（与既有行为一致）
                    let kind = if dl.is_some_and(|k| k == b) {
                        Quick::Download
                    } else if lk.is_some_and(|k| k == b) {
                        Quick::Like
                    } else if ul.is_some_and(|k| k == b) {
                        Quick::Unlike
                    } else {
                        Quick::Trash
                    };
                    req_id += 1;
                    let locked = async {
                        let pos = ipc_get(&sock, "playlist-pos", req_id)
                            .await
                            .and_then(|v| v.as_i64())?;
                        let (id, label, _) = queue
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(pos as usize)
                            .cloned()?;
                        Some((id, label))
                    }
                    .await;
                    match locked {
                        Some((id, label)) => {
                            // like/unlike 按键瞬间出 braille 进度动画（m1198），
                            // 不等 guard 轮询——用户按了立刻看到命令已收到
                            if matches!(kind, Quick::Like | Quick::Unlike) {
                                progress_start(format!(
                                    "{}「{label}」…",
                                    if kind == Quick::Like {
                                        "正在喜欢"
                                    } else {
                                        "正在取消喜欢"
                                    }
                                ));
                            }
                            QUICK_REQS
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push((kind, id, label));
                            // 即时唤醒 guard 消费（m1198 提速）：原等 2s select
                            // 或上轮 guard 跑完（取址轮可达数十秒），按键反馈延迟大
                            NAV_NOTIFY.notify_one();
                        }
                        // 空闲(pos=-1)/IPC 失败/越界：明确提示，不再静默吞键
                        None => feedback("× 无法锁定当前曲目"),
                    }
                }
                // 其余可打印 ASCII 键位语义交回 mpv 默认绑定（[ ] 变速、< > 切曲、
                // , . seek、m 静音、f 全屏、数字跳转等全可用）
                0x21..=0x7e => {
                    let ch = (b as char).to_string();
                    let cmd = serde_json::json!({ "command": ["keypress", ch] }).to_string();
                    let _ = ipc_send(&sock, &cmd).await;
                }
                0x7f => {
                    let _ = ipc_send(&sock, r#"{"command":["keypress","BS"]}"#).await;
                }
                _ => {} // \r\n 与高位 UTF-8 字节丢弃
            }
        }
    })
}

/// 生成 mpv IPC socket 路径（tmp 下，带 pid 避免冲突）
pub fn socket_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("ncm-mpv-{}.sock", std::process::id()))
}

/// 删除可能残留的旧 socket 文件
pub fn cleanup_socket(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// OC-38：检测部署位 `~/cmd/ncm` 是否比自身新（播放中升级了二进制但进程
/// 还是旧版 = 修复不生效的误判来源）——新则开播一次性提示「重启后生效」。
/// 每进程至多查一次/提示一次（AtomicBool swap），检测失败静默不打扰。
static NEW_VER_HINTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 检测 `home/cmd/ncm` 是否比自身二进制新（同一文件=部署位跑自身 → false；
/// 任一侧元数据缺失 → false 静默）。抽出便于单测。
fn deployed_newer_than(home: &std::path::Path, me: &std::path::Path) -> bool {
    let Ok(mine) = std::fs::metadata(me).and_then(|m| m.modified()) else {
        return false;
    };
    let deployed = home.join("cmd").join("ncm");
    if deployed == me {
        return false; // 自己就跑在部署位（同一文件）
    }
    let Ok(theirs) = std::fs::metadata(&deployed).and_then(|m| m.modified()) else {
        return false;
    };
    theirs > mine
}

fn hint_new_version_once() {
    if NEW_VER_HINTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return; // 已提示过（多 overlay / 重复调用），勿刷屏
    }
    let newer = std::env::current_exe()
        .ok()
        .and_then(|me| std::env::var_os("HOME").map(|h| (me, h)))
        .is_some_and(|(me, home)| deployed_newer_than(std::path::Path::new(&home), &me));
    if newer {
        toast("检测到新版本已部署，重启后生效");
    }
}

/// 播放期提示：overlay 活着时走第二行 FEEDBACK（2s 自动消失不留痕，
/// 与按键反馈同位同风格）；overlay 停了才退回「清底行+滚动区打印」老路径
pub fn toast(msg: &str) {
    crate::log::info("toast", msg); // 单点：所有播放期提示（含 mpv stderr 过滤行）进日志
    use std::io::IsTerminal;
    if !std::io::stderr().is_terminal() {
        return;
    }
    #[cfg(unix)]
    {
        if OVERLAY_ALIVE.load(std::sync::atomic::Ordering::Relaxed) {
            feedback(msg.to_string());
            return;
        }
    }
    let _g = canvas_lock();
    clear_overlay_rows_locked();
    eprintln!("{}", crate::ui::dim(msg));
    // 底行被清：标记重画，overlay 即刻恢复歌词（暂停时无 time-pos 事件也要恢复）
    CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// 捕获 mpv/ffplay stderr：终端不再直接受其输出（底行歌词不会被插行打乱），
/// 过滤后把有用的行（错误/音频设备/解码等）以 toast 打出
pub fn spawn_output_filter<R>(output: R) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut lines = BufReader::new(output).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(msg) = useful_log(&line) {
                toast(&format!("× {msg}"));
            }
        }
    })
}

/// 剥离 ANSI 转义序列（mpv 可能带终端色，toast 统一重上灰色防串色）
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\x1b' && it.clone().next() == Some('[') {
            it.next();
            for c2 in it.by_ref() {
                if c2.is_ascii_alphabetic() || c2 == '@' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 从播放器日志行提取值得展示的内容；噪声/正常信息返回 None
fn useful_log(line: &str) -> Option<String> {
    let cleaned = strip_ansi(line);
    let t = cleaned.trim();
    if t.is_empty() {
        return None;
    }
    // 我们自己的 IPC/memfd 杂散日志（高频且无意义）
    if t.contains("memfd") || t.contains("[ipc") || t.contains("ipc_") {
        return None;
    }
    // 正常播放信息（已有 ▶ 切曲行/队列表接管）；比较用 trim 后文本
    if t.starts_with("Playing:") || t.starts_with("(+)") || t.starts_with("AV:") {
        return None;
    }
    Some(t.to_string())
}

/// 启动歌词同步任务；mpv 退出（socket EOF）后自动结束并换行收尾
///
/// `tracks[i]` 对应 mpv 播放列表第 i 项；超出范围的 playlist-pos 显示歌名占位。
/// Windows 无 unix domain socket，为空实现（调用方已用 `cfg!(unix)` 门控）。
#[cfg(unix)]
pub fn spawn_overlay(
    sock: std::path::PathBuf,
    tracks: Arc<std::sync::RwLock<Vec<LyricTrack>>>,
    liked: SharedLiked,
    ncm: crate::api::Ncm,
    disp: DisplayCfg,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        use std::io::IsTerminal;
        let tty = std::io::stderr().is_terminal();
        if let Err(e) = overlay_loop(&sock, &tracks, &liked, &ncm, &disp).await {
            // mpv 不在或提前退出属正常收尾，静默；其余清完底行再打一行提示
            if e.kind() != std::io::ErrorKind::NotFound {
                if tty {
                    clear_overlay_rows();
                    eprintln!("(歌词同步: {e})");
                } else {
                    eprintln!("(歌词同步: {e})");
                }
            }
        } else if tty {
            clear_overlay_rows();
        }
    })
}

#[cfg(not(unix))]
pub fn spawn_overlay(
    _sock: std::path::PathBuf,
    _tracks: Arc<std::sync::RwLock<Vec<LyricTrack>>>,
    _liked: SharedLiked,
    _ncm: crate::api::Ncm,
    _disp: DisplayCfg,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async {})
}

/// 漫游用：连接 mpv IPC 发送命令（不读回应，适合 loadfile append）
#[cfg(unix)]
pub async fn ipc_send(sock: &Path, cmd: &str) -> std::io::Result<()> {
    let mut s = UnixStream::connect(sock).await?;
    s.write_all(cmd.as_bytes()).await?;
    s.write_all(b"\n").await?;
    s.flush().await?;
    Ok(())
}

/// 漫游用：查询单个属性（按 request_id 匹配回应）；连接失败、超时或属性错误返回 None
/// 全程 2s 超时兜底：mpv 卡死/不回包时 guard 不能无限挂在 next_line 上
#[cfg(unix)]
pub async fn ipc_get(sock: &Path, prop: &str, req_id: u64) -> Option<Value> {
    let fut = async move {
        let mut s = UnixStream::connect(sock).await.ok()?;
        let cmd =
            format!("{{\"command\":[\"get_property\",\"{prop}\"],\"request_id\":{req_id}}}\n");
        s.write_all(cmd.as_bytes()).await.ok()?;
        s.flush().await.ok()?;
        let mut lines = TokioBufReader::new(s).lines();
        // mpv 可能先回无关行，最多读 8 条找匹配的 request_id
        for _ in 0..8 {
            let raw = lines.next_line().await.ok()??;
            let v: Value = serde_json::from_str(&raw).ok()?;
            if v["request_id"].as_u64() == Some(req_id) {
                return (v["error"].as_str() == Some("success")).then(|| v["data"].clone());
            }
        }
        None
    };
    tokio::time::timeout(Duration::from_secs(2), fut)
        .await
        .ok()
        .flatten()
}

/// 同连接批量查询多个属性（每命令带独立 request_id，按 id 匹配回应）：
/// guard 每轮 pos/count/pause 原 3 条独立连接→1 条（mpv 连接建立有开销，
/// 2s 轮询常态下省 2/3 连接往返）；连接失败返回全 None，单属性失败该位 None
#[cfg(unix)]
pub async fn ipc_get_many(sock: &Path, props: &[&str], req_id: u64) -> Vec<Option<Value>> {
    let fut = async move {
        let mut out: Vec<Option<Value>> = vec![None; props.len()];
        let mut s = match UnixStream::connect(sock).await {
            Ok(s) => s,
            Err(_) => return out,
        };
        for (i, p) in props.iter().enumerate() {
            let cmd = format!(
                "{{\"command\":[\"get_property\",\"{p}\"],\"request_id\":{}}}\n",
                req_id + i as u64
            );
            if s.write_all(cmd.as_bytes()).await.is_err() || s.flush().await.is_err() {
                return out; // 半途断连：已写出的命令回包随连接作废，按全失败计
            }
        }
        let mut lines = TokioBufReader::new(s).lines();
        // 最多读 props.len()+8 行找齐全部 request_id（mpv 可能先回无关行）
        for _ in 0..(props.len() + 8) {
            let raw = match lines.next_line().await {
                Ok(Some(raw)) => raw,
                _ => break,
            };
            let Ok(v) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let Some(rid) = v["request_id"].as_u64() else {
                continue;
            };
            let idx = rid.wrapping_sub(req_id) as usize;
            if idx < props.len() {
                out[idx] = (v["error"].as_str() == Some("success")).then(|| v["data"].clone());
                if out.iter().all(|o| o.is_some()) {
                    break;
                }
            }
        }
        out
    };
    tokio::time::timeout(Duration::from_secs(2), fut)
        .await
        .unwrap_or_else(|_| vec![None; props.len()])
}

/// 同连接顺序 add volume 后读回显值：防两条独立连接交错时 get 读到加前的旧音量
#[cfg(unix)]
async fn ipc_add_volume(sock: &Path, step: i64) -> Option<f64> {
    use tokio::io::AsyncWriteExt as _;
    let fut = async move {
        let mut s = UnixStream::connect(sock).await.ok()?;
        s.write_all(
            format!("{{\"command\":[\"add\",\"volume\",{step}],\"request_id\":49998}}\n")
                .as_bytes(),
        )
        .await
        .ok()?;
        let mut lines = TokioBufReader::new(s).lines();
        for _ in 0..8 {
            let raw = lines.next_line().await.ok()??;
            let v: Value = serde_json::from_str(&raw).ok()?;
            if v["request_id"].as_u64() == Some(49998) {
                break;
            }
        }
        let mut s2 = lines.into_inner();
        s2.write_all(b"{\"command\":[\"get_property\",\"volume\"],\"request_id\":49999}\n")
            .await
            .ok()?;
        s2.flush().await.ok()?;
        let mut lines = TokioBufReader::new(s2).lines();
        for _ in 0..8 {
            let raw = lines.next_line().await.ok()??;
            let v: Value = serde_json::from_str(&raw).ok()?;
            if v["request_id"].as_u64() == Some(49999) {
                return (v["error"].as_str() == Some("success"))
                    .then(|| v["data"].as_f64())
                    .flatten();
            }
        }
        None
    };
    tokio::time::timeout(Duration::from_secs(2), fut)
        .await
        .ok()
        .flatten()
}

/// 补取尝试记录：曲 id → (上次发起红心数请求时刻, 上次发起评论数请求时刻)
#[cfg(unix)]
type BackfillAttempts = std::sync::Arc<
    std::sync::Mutex<std::collections::HashMap<u64, (std::time::Instant, std::time::Instant)>>,
>;

/// 歌词补取尝试记录：曲 id → (上次发起时刻, 已尝试次数)
#[cfg(unix)]
type LyricAttempts =
    std::sync::Arc<std::sync::Mutex<std::collections::HashMap<u64, (std::time::Instant, u8)>>>;

#[cfg(unix)]
static LYRIC_ATTEMPTS: std::sync::LazyLock<LyricAttempts> =
    std::sync::LazyLock::new(|| std::sync::Arc::new(std::sync::Mutex::new(Default::default())));

/// 歌词空轨后台重试（m1193）：guard 续取/启动批量取歌词 4s 超时失败后原永不
/// 重试，整首只剩歌名占位——切曲与每秒事件触发，按曲 id 去抖 3s、每曲最多
/// 5 次（纯音乐无歌词不空转），取到即写回并重画（按曲 id 匹配且当前仍空，
/// 防 guard 续入新轨覆盖）
#[cfg(unix)]
fn spawn_lyric_retry(
    ncm: &crate::api::Ncm,
    tracks: &Arc<std::sync::RwLock<Vec<LyricTrack>>>,
    tid: u64,
) {
    if tid == 0 {
        return;
    }
    let now = std::time::Instant::now();
    const GAP: std::time::Duration = std::time::Duration::from_secs(3);
    const MAX_TRY: u8 = 5;
    {
        let mut m = LYRIC_ATTEMPTS.lock().unwrap_or_else(|e| e.into_inner());
        // 淘汰超 10min 的旧记录（m1217 内存审计 113③）：static 只 insert
        // 不 remove 会随播放曲数无限涨（64-80B/首）；MAX_TRY 后的记录
        // 10min 内仍有效防重试，过期即清（长跑重试语义不变）
        const TTL: std::time::Duration = std::time::Duration::from_secs(600);
        m.retain(|_, (last, _)| now.duration_since(*last) < TTL);
        match m.get_mut(&tid) {
            Some((last, n)) => {
                if now.duration_since(*last) < GAP || *n >= MAX_TRY {
                    return;
                }
                *last = now;
                *n += 1;
            }
            None => {
                m.insert(tid, (now, 1));
            }
        }
    }
    let ncm = ncm.clone();
    let tracks = tracks.clone();
    tokio::spawn(async move {
        const TIMEOUT: Duration = Duration::from_secs(6);
        let Ok(Ok(v)) = tokio::time::timeout(TIMEOUT, ncm.lyric(tid)).await else {
            return; // 超时/失败：等下轮（3s 去抖、5 次上限）再试
        };
        let lines = crate::lrc::timeline_from_lyric(&v);
        if lines.is_empty() {
            return;
        }
        let mut ts = tracks.write().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = ts.iter_mut().find(|t| t.id == tid && t.lines.is_empty()) {
            t.lines = lines;
            drop(ts);
            CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
}

/// 按需后台补取当前曲喜欢人数/评论数。
/// 每次切曲/每秒事件都会调用（内部按曲 id 去抖 6s，防重复请求被风控），
/// 请求在后台任务执行（2s 超时，不阻塞 overlay 事件循环——旧实现同步等 1s
/// 会卡歌词刷新），写回按曲 id 匹配而非索引（防 guard 续入/索引错位），
/// 失败不置 fetched，下次事件 6s 后自动重试（修"补取只成功一次、后续失效"）
#[cfg(unix)]
fn spawn_backfill(
    ncm: &crate::api::Ncm,
    tracks: &Arc<std::sync::RwLock<Vec<LyricTrack>>>,
    attempts: &BackfillAttempts,
    tid: u64,
    want_red: bool,
    want_cmt: bool,
) {
    if tid == 0 || (!want_red && !want_cmt) {
        return;
    }
    let now = std::time::Instant::now();
    const BACKFILL_GAP: std::time::Duration = std::time::Duration::from_secs(3);
    let (do_red, do_cmt) = {
        let mut m = attempts.lock().unwrap_or_else(|e| e.into_inner());
        let e = m.entry(tid).or_insert((now, now));
        let fire = |last: &mut std::time::Instant| -> bool {
            if now.duration_since(*last) >= BACKFILL_GAP {
                *last = now;
                true
            } else {
                false
            }
        };
        (want_red && fire(&mut e.0), want_cmt && fire(&mut e.1))
    };
    if !do_red && !do_cmt {
        return;
    }
    let ncm = ncm.clone();
    let tracks = tracks.clone();
    tokio::spawn(async move {
        // 慢网络下单请求常超 2s，超时过短会导致整首播完都取不到（时显时不显）；
        // 8s 覆盖慢网络，去抖 3s 保证失败后较快重试
        const BACKFILL_TIMEOUT: Duration = Duration::from_secs(8);
        let (red, cmt) = tokio::join!(
            async {
                if do_red {
                    tokio::time::timeout(BACKFILL_TIMEOUT, ncm.song_red_count(tid))
                        .await
                        .ok()
                        .and_then(Result::ok)
                } else {
                    None
                }
            },
            async {
                if do_cmt {
                    tokio::time::timeout(BACKFILL_TIMEOUT, ncm.song_comments(tid, 1))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .map(|(_, total)| total)
                } else {
                    None
                }
            }
        );
        let mut updated = false;
        {
            let mut ts = tracks.write().unwrap_or_else(|e| e.into_inner());
            // 按 id 匹配写回（不依赖 cur_idx：写错索引会污染其他曲的状态）
            if let Some(t) = ts.iter_mut().find(|t| t.id == tid) {
                // Some(0) 也写入：取到过就显示 *0，便于识别接口失败
                if let Some(n) = red {
                    t.like_count = Some(n);
                    t.red_fetched = true;
                    updated = true;
                }
                if let Some(n) = cmt {
                    t.comment_count = Some(n);
                    t.cmt_fetched = true;
                    updated = true;
                }
            }
        }
        if updated {
            mark_dirty(); // 暂停/无 time-pos 时状态栏也立刻重画
        }
    });
}

#[cfg(unix)]
async fn overlay_loop(
    sock: &Path,
    tracks: &Arc<std::sync::RwLock<Vec<LyricTrack>>>,
    liked: &SharedLiked,
    ncm: &crate::api::Ncm,
    disp: &DisplayCfg,
) -> std::io::Result<()> {
    // overlay 生命周期标记：活着时 toast 走第二行 FEEDBACK，退出（含提前 Err）
    // 自动回落为滚动区打印，防提示发给已死的渲染循环而丢失
    struct AliveGuard;
    impl Drop for AliveGuard {
        fn drop(&mut self) {
            OVERLAY_ALIVE.store(false, std::sync::atomic::Ordering::Relaxed);
            // 退出即卸汇+清过程行：后续输出回滚动区原路径，底行块不留残影
            crate::ui::clear_sink();
            clear_process();
        }
    }
    OVERLAY_ALIVE.store(true, std::sync::atomic::Ordering::Relaxed);
    install_ui_sink();
    let _alive = AliveGuard;
    // mpv 启动后才创建 socket，重试等待（最多 ~5s）
    let stream = {
        let mut last = None;
        let mut ok = None;
        for _ in 0..50 {
            match UnixStream::connect(sock).await {
                Ok(s) => {
                    ok = Some(s);
                    break;
                }
                Err(e) => last = Some(e),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        match ok {
            Some(s) => s,
            None => {
                return Err(last.unwrap_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::NotFound, "连接 mpv IPC 失败")
                }))
            }
        }
    };
    let (read, mut write) = stream.into_split();
    for (id, prop) in [
        (1, "time-pos"),
        (2, "playlist-pos"),
        (3, "duration"),
        // 播放器状态属性：mpv 侧变化（[] { } 0/9 * f m 等原生键、脚本）经
        // property-change 统一 toast——ncm 不再靠自己按键推断状态
        (4, "speed"),
        (5, "volume"),
        (6, "mute"),
        (7, "fullscreen"),
    ] {
        let cmd = format!("{{\"command\":[\"observe_property\",{id},\"{prop}\"]}}\n");
        write.write_all(cmd.as_bytes()).await?;
    }
    write.flush().await?;

    // OC-38：部署位 ~/cmd/ncm 比自身新（播放中已升级但进程还是旧二进制）→
    // 开播一次性提示，防「修好的没生效」误判；每进程至多一次，勿刷屏
    hint_new_version_once();

    let mut cur_idx: usize = 0;
    let mut last_line: Option<(String, Option<String>)> = None;
    let mut last_sig: Option<LineSig> = None; // 歌词行比对签名（Copy，免逐事件 String clone）
    let mut last_sec: Option<u64> = None;
    let mut cur_t: f64 = 0.0;
    let mut dur: Option<f64> = None;
    // 列表操作（reconcile remove/insert）会改 playlist-pos 数字但音频不换：此时
    // ts[cur_idx] 仍对应当前音频，若跟着 pos 改 idx 会歌名/元数据错位。判据：
    // 真换曲必伴随 time-pos 归零（observe 事件顺序不定，两种都兜）——
    // reset_seen=time-pos 已归零；pending_pos=已见 pos 变化待确认。
    let mut pending_pos: Option<usize> = None;
    let mut reset_seen = false;
    // 播放器状态属性前值：observe 首推只记录不 toast，其后 diff 到变化才提示
    let mut prev_speed: Option<f64> = None;
    let mut prev_volume: Option<f64> = None;
    let mut prev_mute: Option<bool> = None;
    let mut prev_full: Option<bool> = None;
    // 补取去抖记录（切曲/每秒事件共用，防同曲 6s 内重复请求）
    let attempts: BackfillAttempts = std::sync::Arc::new(std::sync::Mutex::new(Default::default()));
    // 换曲应用：重置对账/底行状态、后台补取、歌名行进滚动历史、重画状态栏
    //（定义须在 attempts 之后：宏卫生按定义点作用域解析局部变量）
    macro_rules! apply_track_change {
        ($i:expr) => {{
            cur_idx = $i;
            last_line = None; // 切曲后重置，等新 time-pos
            last_sec = None;
            cur_t = 0.0;
            // dur 不清（m1193）：duration 事件可能先于本宏到达（observe 顺序
            // 不定），清了之后同值时长 mpv 不再推 → 进度条永久消失；沿用旧值
            // 等新曲 duration 覆盖（不同值必推、相同值沿用恰好正确、探测中
            // mpv 推 null 也会随后推真值）
            //（原 `dur = None` 是进度条偶发不显示的根因）
            // 歌单/搜索来源 Track 无 likeCount/评论数：切曲时发起后台
            // 补取（2s 超时不阻塞事件循环，按曲 id 去抖 6s，失败自动重试）
            {
                let (tid, want_red, want_cmt, no_lyric) = {
                    let ts = tracks.read().unwrap_or_else(|e| e.into_inner());
                    match ts.get(cur_idx) {
                        Some(t) => (
                            t.id,
                            t.like_count.is_none(),
                            disp.show_comments && t.comment_count.is_none(),
                            t.lines.is_empty(),
                        ),
                        None => (0, false, false, false),
                    }
                };
                spawn_backfill(ncm, tracks, &attempts, tid, want_red, want_cmt);
                if no_lyric {
                    spawn_lyric_retry(ncm, tracks, tid); // 切曲歌词空：立即补（m1193）
                }
            }
            let ts = tracks.read().unwrap_or_else(|e| e.into_inner());
            // 切曲往滚动历史打一行歌名（先清底行，行独立可回翻）；
            // 收藏/热度已上移状态栏（行1），不再拼在歌名后
            if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
                let label = ts.get(cur_idx).map(|t| t.label.as_str()).unwrap_or("");
                clear_overlay_rows(); // 清底行，歌名行进滚动历史
                eprintln!(
                    "{}",
                    crate::ui::dim(&format!("▶ [{}/{}] {}", cur_idx + 1, ts.len(), label))
                );
            }
            print_row(ts.as_slice(), cur_idx, None, None, None, liked, disp);
        }};
    }
    let mut lines = TokioBufReader::new(read).lines();
    loop {
        // 400ms 轮询：toast 清底行后无事件（暂停/停秒）也要立即重画，防歌词滞留
        let next = tokio::time::timeout(Duration::from_millis(400), lines.next_line()).await;
        if CANVAS_DIRTY.swap(false, std::sync::atomic::Ordering::Relaxed) {
            let ts = tracks.read().unwrap_or_else(|e| e.into_inner());
            let line = current_line(ts.as_slice(), cur_idx, cur_t).map(|(_, l)| l);
            let ltxt = line.as_ref().map(|(m, s)| (m.as_str(), s.as_deref()));
            print_row(
                ts.as_slice(),
                cur_idx,
                ltxt,
                (cur_t > 0.0).then_some(cur_t),
                dur,
                liked,
                disp,
            );
            last_line = line;
            last_sec = (cur_t >= 0.0).then_some(cur_t as u64);
        }
        let raw = match next {
            Ok(Ok(Some(raw))) => raw,
            Ok(Ok(None)) | Ok(Err(_)) => break, // EOF / 读错误 → 结束
            Err(_) => continue,                 // 超时：只处理 dirty
        };
        let Ok(ev) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if ev["event"] == "property-change" {
            match ev["name"].as_str() {
                Some("playlist-pos") => {
                    if let Some(i) = ev["data"].as_u64() {
                        if reset_seen {
                            // time-pos 已归零 → 真换曲，立即应用
                            reset_seen = false;
                            pending_pos = None;
                            apply_track_change!(i as usize);
                        } else {
                            // 无归零信号：可能列表操作（remove/insert 改 pos 音频未换）
                            // 挂 pending 等 time-pos 确认——>0 丢弃保持 cur_idx，=0 应用
                            pending_pos = Some(i as usize);
                        }
                    }
                }
                Some("time-pos") => {
                    if let Some(t) = ev["data"].as_f64() {
                        if t <= 0.05 {
                            // 归零=真换曲信号：有挂起的 pos 变化则立即应用
                            reset_seen = true;
                            if let Some(i) = pending_pos.take() {
                                reset_seen = false;
                                apply_track_change!(i);
                                continue; // 已按新曲重画，本条 0 不再走下方歌词逻辑
                            }
                        } else {
                            // 时间正常推进：挂起的 pos 变化未等到归零 → 列表操作，
                            // 丢弃并保持 cur_idx（音频未换，ts[cur_idx] 仍正确）
                            reset_seen = false;
                            pending_pos = None;
                        }
                        cur_t = t;
                        let sec = t as u64;
                        // 一次读锁完成「补取判定+歌词行+重画」（原两段各拿一次读锁）；
                        // 补取移进「秒变或歌词行变」分支——原每事件跑（20-60 次/s），
                        // attempts 3s 去抖下纯属空转，注释本意就是每秒一次
                        let ts = tracks.read().unwrap_or_else(|e| e.into_inner());
                        let got = current_line(ts.as_slice(), cur_idx, t);
                        let sig = got.as_ref().map(|(s, _)| *s);
                        if sig != last_sig || last_sec != Some(sec) {
                            // 切曲补取失败/被跳过时，播放中按秒重试直到取到
                            let (tid, want_red, want_cmt, no_lyric) = match ts.get(cur_idx) {
                                Some(tk) => (
                                    tk.id,
                                    tk.like_count.is_none(),
                                    disp.show_comments && tk.comment_count.is_none(),
                                    tk.lines.is_empty(),
                                ),
                                None => (0, false, false, false),
                            };
                            spawn_backfill(ncm, tracks, &attempts, tid, want_red, want_cmt);
                            if no_lyric {
                                // 每秒事件持续补（内部 3s 去抖、5 次上限），
                                // 覆盖切曲那次 4s 超时失败的场景（m1193）
                                spawn_lyric_retry(ncm, tracks, tid);
                            }
                            last_sig = sig;
                            last_sec = Some(sec);
                            // 比对用 Copy 的 sig，行真变了才 move owned 进 last_line
                            if let Some((_, line)) = got {
                                let ltxt = Some((line.0.as_str(), line.1.as_deref()));
                                print_row(ts.as_slice(), cur_idx, ltxt, Some(t), dur, liked, disp);
                                last_line = Some(line);
                            } else {
                                print_row(ts.as_slice(), cur_idx, None, Some(t), dur, liked, disp);
                                last_line = None;
                            }
                        }
                    }
                }
                Some("duration") => {
                    dur = ev["data"].as_f64().filter(|d| *d > 0.0);
                    let ts = tracks.read().unwrap_or_else(|e| e.into_inner());
                    // duration 对账已删（#20）：时长是易变属性（漫游元数据偏差/试听
                    // 截断/广告头），±5s 代理误报 358/400；错位检测改由 guard 每 60s
                    // URL 真值全量抽检兜底（强标识，count 相等也查）
                    print_row(
                        ts.as_slice(),
                        cur_idx,
                        last_line
                            .as_ref()
                            .map(|(main, sub)| (main.as_str(), sub.as_deref())),
                        (cur_t > 0.0).then_some(cur_t),
                        dur,
                        liked,
                        disp,
                    );
                }
                Some("speed") => {
                    // 倍速变化（[] { } mpv 原生键、脚本）：diff 到变化才 toast，首推只记录
                    if let Some(v) = ev["data"].as_f64() {
                        if prev_speed.is_some_and(|p| (p - v).abs() > 0.01) {
                            toast(&format!("倍速 {v}×"));
                        }
                        prev_speed = Some(v);
                    } else {
                        prev_speed = None;
                    }
                }
                Some("volume") => {
                    // 音量变化（9/0/* mpv 原生键与 ncm 拦截共用此出口，防双 toast）
                    if let Some(v) = ev["data"].as_f64() {
                        if prev_volume.is_some_and(|p| (p - v).abs() > 0.5) {
                            toast(&format!("♪ 音量 {v:.0}%"));
                        }
                        prev_volume = Some(v);
                    } else {
                        prev_volume = None;
                    }
                }
                Some("mute") => {
                    if let Some(m) = ev["data"].as_bool() {
                        if prev_mute.is_some_and(|p| p != m) {
                            toast(if m { "静音" } else { "取消静音" });
                        }
                        prev_mute = Some(m);
                    } else {
                        prev_mute = None;
                    }
                }
                Some("fullscreen") => {
                    if let Some(f) = ev["data"].as_bool() {
                        if prev_full.is_some_and(|p| p != f) {
                            toast(if f { "全屏" } else { "退出全屏" });
                        }
                        prev_full = Some(f);
                    } else {
                        prev_full = None;
                    }
                }
                _ => {}
            }
        } else if ev["event"] == "shutdown" {
            // end-file 在播放列表每首结束时也触发，不退出——切曲由 playlist-pos 驱动
            break;
        }
    }
    Ok(())
}

/// 歌词行比对签名（Copy）：热路径逐事件比对免 String clone——
/// 行没变就不重建 last_line/不重画，只有真正换行才 move owned 进存储
#[cfg(unix)]
#[derive(Debug, PartialEq, Clone, Copy)]
enum LineSig {
    /// 歌名占位（无歌词/前奏/停留超 30s 过期）
    Label,
    /// 原文+译文成对行（下标对）
    Pair(usize, usize),
    /// 单行（下标）
    Single(usize),
}

/// 二分查找当前时间对应的歌词行；无命中返回 None
#[cfg(unix)]
fn current_line(
    tracks: &[LyricTrack],
    idx: usize,
    t: f64,
) -> Option<(LineSig, (String, Option<String>))> {
    let track = tracks.get(idx)?;
    if track.lines.is_empty() {
        return Some((LineSig::Label, (track.label.clone(), None))); // 无歌词 → 歌名占位
    }
    // 找到最后一个 t_line <= t 的行（容忍 seek 回退）
    let mut lo = 0usize;
    let mut hi = track.lines.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if track.lines[mid].0 <= t {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 && track.lines[0].0 > t {
        return Some((LineSig::Label, (track.label.clone(), None))); // 前奏段
    }
    let i = lo - 1;
    let (ts, text) = &track.lines[i];
    // 停留超过 30s 视为该行已过期（长间隔），回退歌名占位
    if t - ts > 30.0 {
        return Some((LineSig::Label, (track.label.clone(), None)));
    }
    // 网易 lrc 原文/译文同刻成对（稳定排序后原文在前）：前条=原文，当前=译文
    if i >= 1 && track.lines[i - 1].0 == track.lines[i].0 {
        Some((
            LineSig::Pair(i - 1, i),
            (track.lines[i - 1].1.clone(), Some(text.clone())),
        ))
    } else {
        Some((LineSig::Single(i), (text.clone(), None)))
    }
}

/// 底行已占行数（0=未画，2=状态栏+歌词，3=含译文）——刷新回移与清理按深度处理
static OVERLAY_ROWS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// stderr 底行画布锁：overlay 刷新 / toast / 清行互斥，防交错写打乱双行状态
static CANVAS: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// 画布被 toast 清过：overlay 需立即重画，否则暂停/无事件时歌词滞留
static CANVAS_DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// overlay_loop 是否在跑：跑着才走 FEEDBACK 第二行渲染，停了 fallback 滚动区打印
static OVERLAY_ALIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 播放期常驻过程行内容（C4）：快捷下载等过程输出，overlay 重画时
/// 渲染为底行块最后一行；无 TTL，被下一条覆盖，overlay 退出清空
static PROCESS: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// overlay 是否在渲染（-v 日志镜像选插入点用）
pub fn overlay_alive() -> bool {
    OVERLAY_ALIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// -v 日志镜像插入滚动历史上方：清底行块 → 写日志行 → 标脏重画
///（防日志行落在块内打乱行深；调用方持 LOG 锁，此处用 try_lock 防死锁）
pub fn mirror_above_overlay(line: &str) {
    let Ok(_g) = CANVAS.try_lock() else {
        return; // 画布正忙：本行只落文件，不冒险插行
    };
    clear_overlay_rows_locked();
    eprintln!("{line}");
    CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// 写入常驻过程行并唤醒重画（ui sink 过程分支调用）
fn process_line(msg: &str) {
    *PROCESS.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.to_string());
    mark_dirty();
}

/// 清空常驻过程行（overlay 退出时调用）
fn clear_process() {
    *PROCESS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// 安装播放期 ui 输出汇（overlay 启动时调用）：
/// 过程/结果 → 常驻第三行；失败 → 状态栏 toast（2s 反馈，不留痕）
pub fn install_ui_sink() {
    crate::ui::set_sink(std::sync::Arc::new(|msg: &str, is_fail: bool| {
        if is_fail {
            toast(&format!("× {msg}"));
        } else {
            process_line(msg);
        }
    }));
}

/// 持有画布锁（overlay print_row 与 toast 互斥写 stderr）
pub(crate) fn canvas_lock() -> std::sync::MutexGuard<'static, ()> {
    CANVAS.lock().unwrap_or_else(|e| e.into_inner())
}

/// 按键就地反馈槽（非 toast）：overlay 渲染时拼在歌词行末尾，2s TTL
#[cfg(unix)]
static FEEDBACK: std::sync::Mutex<Option<(String, std::time::Instant, bool)>> =
    std::sync::Mutex::new(None);

/// 进行中操作的进度提示（m1198）：like/unlike 按键瞬间即出 braille 盲文动画，
/// 覆盖「按键→guard 消费→API 往返」全程，完成后由调用方清掉换结果 toast；
/// 10s 兜底过期——漏清路径动画也不会永久卡住状态栏
#[cfg(unix)]
static PROGRESS: std::sync::Mutex<Option<(String, std::time::Instant)>> =
    std::sync::Mutex::new(None);

/// braille 盲文加载帧（用户点名的经典 ⠋⠙⠹ 动画），90ms 一帧
#[cfg(unix)]
const PROGRESS_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[cfg(unix)]
const PROGRESS_TTL: Duration = Duration::from_secs(10);

/// 结束进度提示的 RAII 守卫：like 任务所有退出路径（成功/失败/提前 return）
/// 自动清动画，防漏调 progress_done 让状态栏卡在加载帧
#[cfg(unix)]
pub struct ProgressGuard;

#[cfg(unix)]
impl Drop for ProgressGuard {
    fn drop(&mut self) {
        progress_done();
    }
}

/// 开始进度提示：按键瞬间调用（即时反馈，不等 guard 轮询）；
/// 起后台刷新循环每 100ms 置 dirty 驱动动画换帧（overlay 400ms tick 渲染）
#[cfg(unix)]
pub fn progress_start(msg: impl Into<String>) {
    *PROGRESS.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((msg.into(), std::time::Instant::now()));
    // 清旧结果提示：上一条 2s TTL 内的 FEEDBACK 会盖住新动画（feedback_now
    // 判定 progress 优先），新操作语义上应立即接管状态栏
    *FEEDBACK.lock().unwrap_or_else(|e| e.into_inner()) = None;
    CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
    tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let done = {
                let mut g = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
                match g.as_ref() {
                    None => true,
                    Some((_, at)) if at.elapsed() >= PROGRESS_TTL => {
                        *g = None; // 兜底过期：清掉并停刷
                        true
                    }
                    Some(_) => false,
                }
            };
            if done {
                break;
            }
            CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
}

/// 结束进度提示（结果 toast 写入前调用，让位给结果反馈）
#[cfg(unix)]
pub fn progress_done() {
    let had = PROGRESS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .is_some();
    if had {
        CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 切曲反馈兜底超时：hold 反馈等 pos 变化清除，切失败时最多挂 10s
#[cfg(unix)]
const FEEDBACK_HOLD_TTL: Duration = Duration::from_secs(10);

/// 写入按键就地反馈并唤醒 overlay 重画；2s 后自动过期（置 dirty 触发重画清除）
#[cfg(unix)]
fn feedback(msg: impl Into<String>) {
    *FEEDBACK.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((msg.into(), std::time::Instant::now(), false));
    CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
    });
}

/// 切曲反馈（hold）：持续显示直到歌真正切过去——guard 检测 pos 变化后
/// 调 `feedback_clear_hold()` 淡出；切失败由 10s 兜底超时清除（m0133）
#[cfg(unix)]
fn feedback_hold(msg: impl Into<String>) {
    *FEEDBACK.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((msg.into(), std::time::Instant::now(), true));
    CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
    tokio::spawn(async {
        tokio::time::sleep(FEEDBACK_HOLD_TTL).await;
        CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
    });
}

/// 歌真正切换完成（guard 观测 pos 变化）：清掉 hold 反馈使其淡出；
/// 非 hold 反馈按自身 2s TTL 走，不受影响
#[cfg(unix)]
pub fn feedback_clear_hold() {
    let mut g = FEEDBACK.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(g.as_ref(), Some((_, _, true))) {
        *g = None;
        CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 读取未过期的就地反馈（print_row 渲染拼接用）：
/// 普通反馈 2s；hold 反馈持续到 pos 变化清除或 10s 兜底
#[cfg(unix)]
fn feedback_now() -> Option<String> {
    // 进行中操作的 braille 动画优先（m1198）：结果 toast 总在 progress_done
    // 之后才写入 FEEDBACK，两者天然不同时刻活跃
    {
        let g = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((msg, at)) = g.as_ref() {
            if at.elapsed() < PROGRESS_TTL {
                let frame = PROGRESS_FRAMES
                    [(at.elapsed().as_millis() / 90) as usize % PROGRESS_FRAMES.len()];
                return Some(format!("{frame} {msg}"));
            }
        }
    }
    let g = FEEDBACK.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().and_then(|(m, at, hold)| {
        let ttl = if *hold {
            FEEDBACK_HOLD_TTL
        } else {
            Duration::from_secs(2)
        };
        (at.elapsed() < ttl).then(|| m.clone())
    })
}

/// 清掉全部底行（状态栏+歌词[+译文]），光标回到首行行首
///（切曲打歌名行、播放结束清理时调用）
pub fn clear_overlay_rows() {
    let _g = canvas_lock();
    clear_overlay_rows_locked();
}

/// 无锁版清理：调用方已持 CANVAS 时用（防 std Mutex 不可重入死锁）
fn clear_overlay_rows_locked() {
    use std::sync::atomic::Ordering::Relaxed;
    let n = OVERLAY_ROWS.swap(0, Relaxed);
    if n == 0 {
        eprint!("\r\x1b[2K");
    } else {
        // 自最底行逐行上移清到首行（光标当前在最底行行尾）
        for k in 0..n {
            eprint!("\r\x1b[2K");
            if k + 1 < n {
                eprint!("\x1b[1A");
            }
        }
    }
    let _ = std::io::Write::flush(&mut std::io::stderr());
}

/// 外部状态变化（红心集合加载完成等）后唤醒 overlay 重画；
/// overlay 400ms 轮询消费，暂停无事件时也能刷新
pub fn mark_dirty() {
    CANVAS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// 在 stderr 刷新播放底行（2~4 行，按 OVERLAY_ROWS 深度回移重画）：
/// 行1 状态栏 = 前缀+时间进度+♥/*N 收藏热度 + 右侧空一格接 toast（2s 反馈）
/// 行2 歌词原文（缩进 2 空格），行3 译文（淡蓝，与原文同列缩进，仅在有译文时占行）
/// 行4 过程行（dim，快捷下载等常驻反馈，仅在有内容时占行）
#[cfg(unix)]
fn print_row(
    tracks: &[LyricTrack],
    idx: usize,
    text: Option<(&str, Option<&str>)>,
    t: Option<f64>,
    dur: Option<f64>,
    liked: &SharedLiked,
    disp: &DisplayCfg,
) {
    use std::io::IsTerminal;
    // 非 TTY（管道/重定向）静默，避免裸 ANSI 序列污染输出
    if !std::io::stderr().is_terminal() {
        return;
    }
    // 注意：画布锁在下方「回移+写入」处才取——行构建/truncate/分配全在锁外，
    // 终端卡顿时锁内只剩拼装与一次 eprint，toast/清行不再排队等构建（B 热路径 3）
    let total = tracks.len();
    let track = tracks.get(idx);
    let name = track.map(|t| t.label.as_str()).unwrap_or("");
    let (main_body, sub_body) = text.unwrap_or((name, None));
    let prefix = format!("♪ [{}/{}]", idx + 1, total);
    // 时间与进度条：mm:ss/mm:ss [bar]
    let meta = match (t, dur) {
        (Some(tt), Some(d)) if d > 0.0 => {
            if tt <= d {
                crate::ui::dim(&format!(
                    " {} / {} {} ",
                    fmt_t(tt),
                    fmt_t(d),
                    crate::ui::render_bar(tt / d, 8)
                ))
            } else {
                crate::ui::dim(&format!(" {} / {} ", fmt_t(tt), fmt_t(d)))
            }
        }
        (Some(tt), _) => crate::ui::dim(&format!(" {} ", fmt_t(tt))),
        _ => String::new(),
    };
    // 状态栏收藏/热度段：♥ 已收藏、\ 未收藏等宽占位（show_heart 门控）；
    // 红心歌单模式下集合未加载完也先显示 ♥（整单皆红心，用 \ 会造成困惑），
    // 加载完成后若该曲确实不在集合（刚被 u 移除）则不显示；
    // *N 喜欢人数（取到即显示，soft_blue，≥1万 显示 x.x万）
    let mut status = String::new();
    if let Some(tr) = track {
        if disp.show_heart {
            let lk = liked.read().unwrap_or_else(|e| e.into_inner());
            if lk.ids.contains(&tr.id) {
                status.push_str(&disp.heart_sym);
            } else if disp.in_loves && !lk.loaded {
                status.push_str(&disp.heart_sym); // 红心歌单且集合未就绪：默认已收藏
            } else if !disp.in_loves {
                status.push('\\'); // 与 ♥ 同宽占位，状态栏列位不跳
            }
        }
        if let Some(lc) = tr.like_count {
            let n = if lc >= 10_000 {
                format!("{:.1}万", lc as f64 / 10_000.0)
            } else {
                lc.to_string()
            };
            if !status.is_empty() {
                status.push(' ');
            }
            status.push_str(&crate::ui::soft_blue(&format!("{}{n}", disp.heat_sym)));
        }
        // 评论总数（play.show-comments 门控；未开启或未取到则不显示）
        if disp.show_comments {
            if let Some(cc) = tr.comment_count {
                let n = if cc >= 10_000 {
                    format!("{:.1}万", cc as f64 / 10_000.0)
                } else {
                    cc.to_string()
                };
                if !status.is_empty() {
                    status.push(' ');
                }
                status.push_str(&crate::ui::dim(&format!("评{n}")));
            }
        }
    }
    // 按键就地反馈（音量/暂停）：状态栏右侧空一格拼接，2s 后自动消失
    let fb = feedback_now();
    // 按 stderr 实际终端宽度算预算（写死 60 会在宽屏截太短、窄屏换行叠影）；
    // 500ms 缓存（原每帧 ioctl，20-60 帧/s 下纯开销），拖窗口 resize 最迟半秒生效
    let term_w = {
        static TW: std::sync::Mutex<(Option<std::time::Instant>, usize)> =
            std::sync::Mutex::new((None, 80));
        let mut tw = TW.lock().unwrap_or_else(|e| e.into_inner());
        if tw
            .0
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(500))
        {
            tw.1 = terminal_size::terminal_size_of(std::io::stderr())
                .map(|(w, _)| w.0 as usize)
                .unwrap_or(80);
            tw.0 = Some(std::time::Instant::now());
        }
        tw.1
    };
    // 行1 状态栏：prefix + gap + 状态段 + toast，超宽右截（toast 先被截，状态段保左）
    let gap = if meta.is_empty() {
        " ".to_string()
    } else {
        meta
    };
    let mut row1 = format!("\x1b[36m{prefix}\x1b[0m{gap}{status}");
    if let Some(f) = &fb {
        if !status.is_empty() {
            row1.push(' ');
        }
        row1.push_str(&format!("\x1b[33m{f}\x1b[0m"));
    }
    row1 = crate::ui::truncate_width(&row1, term_w);
    // 行2/行3 歌词：缩进 2 空格同列对齐，预算 = 终宽 - 缩进 - 留边
    let budget = term_w.saturating_sub(2 + 1);
    let row2 = format!("  {}", crate::ui::truncate_width(main_body, budget));
    let row3 = sub_body.filter(|s| !s.is_empty()).map(|s| {
        format!(
            "  {}",
            crate::ui::soft_blue(&crate::ui::truncate_width(s, budget))
        )
    });
    // 常驻过程行（C4）：歌词/译文之下，快捷下载等过程输出
    let proc = PROCESS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let row4 = proc.filter(|s| !s.is_empty()).map(|s| {
        format!(
            "  {}",
            crate::ui::dim(&crate::ui::truncate_width(&s, budget))
        )
    });
    use std::sync::atomic::Ordering::Relaxed;
    // 持画布锁：与 toast/清行互斥，防交错写打乱多行状态（构建已在锁外完成）
    let _g = canvas_lock();
    let mut out = String::new();
    // 回移到首行（旧行深 >1 时上移 行深-1），逐行清后重画
    let prev = OVERLAY_ROWS.load(Relaxed);
    if prev > 1 {
        out.push_str(&format!("\x1b[{}A", prev - 1));
    }
    out.push_str(&format!("\r\x1b[2K{row1}\n\r\x1b[2K{row2}"));
    let mut rows = 2u8;
    if let Some(r3) = &row3 {
        out.push_str(&format!("\n\r\x1b[2K{r3}"));
        rows = 3;
    }
    if let Some(r4) = &row4 {
        out.push_str(&format!("\n\r\x1b[2K{r4}"));
        rows += 1;
    }
    // 旧行更深（3→2 译文消失）：下移清残留行再回到当前底行
    if prev > rows {
        for _ in 0..(prev - rows) {
            out.push_str("\n\r\x1b[2K");
        }
        out.push_str(&format!("\x1b[{}A", prev - rows));
    }
    OVERLAY_ROWS.store(rows, Relaxed);
    eprint!("{out}");
    let _ = std::io::Write::flush(&mut std::io::stderr());
}

/// 秒 → mm:ss
#[cfg(unix)]
fn fmt_t(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

#[cfg(all(test, unix))]
mod tests {
    use super::{current_line, useful_log, Cycle, LyricTrack, PlayState};

    // —— OC-38 部署位新版本检测（deployed_newer_than 四形态）——
    #[test]
    fn deployed_newer_detection() {
        use std::os::unix::ffi::OsStrExt;
        // 显式 mtime（秒），防同秒写入精度 flaky
        let set_mtime = |p: &std::path::Path, secs: i64| {
            let tv = libc::timeval {
                tv_sec: secs,
                tv_usec: 0,
            };
            let times = [tv, tv];
            let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::utimes(c.as_ptr(), times.as_ptr()) }, 0);
        };
        let dir = std::env::temp_dir().join(format!("ncm-oc38-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("cmd"));
        let me = dir.join("me-bin");
        let deployed = dir.join("cmd").join("ncm");
        std::fs::write(&me, b"a").unwrap();
        std::fs::write(&deployed, b"b").unwrap();

        set_mtime(&me, 1000);
        set_mtime(&deployed, 2000);
        assert!(super::deployed_newer_than(&dir, &me), "部署位更新 → true");

        set_mtime(&deployed, 500);
        assert!(!super::deployed_newer_than(&dir, &me), "部署位更旧 → false");

        std::fs::remove_file(&deployed).unwrap();
        assert!(!super::deployed_newer_than(&dir, &me), "部署位缺失 → false");

        // 同一文件（自身就跑在部署位）→ false，不自我提示
        std::fs::write(&deployed, b"b").unwrap();
        assert!(
            !super::deployed_newer_than(&dir, &dir.join("cmd").join("ncm")),
            "同一文件 → false"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // —— 心动起始曲 key（m1200）——
    #[test]
    fn heart_key_parse_and_extract() {
        // heart:KEY 解析为心动循环轴（KEY 不进两轴状态）
        assert_eq!(
            PlayState::parse("heart:12345"),
            Some(PlayState::new(Cycle::Heart, false))
        );
        assert_eq!(
            PlayState::parse("heart:晴天,shuffle"),
            Some(PlayState::new(Cycle::Heart, true))
        );
        assert_eq!(
            PlayState::parse("heart:"),
            Some(PlayState::new(Cycle::Heart, false))
        ); // 空 KEY 由 heart_key 过滤，启动回退首曲
           // heart_key 抽取：id/关键词原样、无 KEY/空 KEY 返回 None、与 shuffle 段共存
        assert_eq!(
            PlayState::heart_key("heart:12345").as_deref(),
            Some("12345")
        );
        assert_eq!(
            PlayState::heart_key("heart:晴天,shuffle").as_deref(),
            Some("晴天")
        );
        assert_eq!(PlayState::heart_key("heart:"), None);
        assert!(PlayState::heart_key("heart").is_none());
        assert!(PlayState::heart_key("sequential").is_none());
    }

    // —— 两轴播放状态（m1187 拍板）——
    // 解析：旧六值兼容 + 新 cycle[,shuffle] 两段格式
    #[test]
    fn playstate_parse_legacy_six_values() {
        assert_eq!(
            PlayState::parse("sequential"),
            Some(PlayState::new(Cycle::Sequential, false))
        );
        assert_eq!(
            PlayState::parse("list-loop"),
            Some(PlayState::new(Cycle::ListLoop, false))
        );
        assert_eq!(
            PlayState::parse("single-loop"),
            Some(PlayState::new(Cycle::SingleLoop, false))
        );
        assert_eq!(
            PlayState::parse("heart"),
            Some(PlayState::new(Cycle::Heart, false))
        );
        // 旧随机值 → shuffle=真（原六枚举的组合语义）
        assert_eq!(
            PlayState::parse("shuffle"),
            Some(PlayState::new(Cycle::Sequential, true))
        );
        assert_eq!(
            PlayState::parse("random-loop"),
            Some(PlayState::new(Cycle::ListLoop, true))
        );
    }

    #[test]
    fn playstate_parse_pair_and_reject() {
        assert_eq!(
            PlayState::parse("list-loop,shuffle"),
            Some(PlayState::new(Cycle::ListLoop, true))
        );
        assert_eq!(
            PlayState::parse("heart,shuffle"),
            Some(PlayState::new(Cycle::Heart, true))
        );
        assert_eq!(
            PlayState::parse("sequential,no-shuffle"),
            Some(PlayState::new(Cycle::Sequential, false))
        );
        // 三段/未知第二段/未知 cycle 一律拒绝（调用方回退默认）
        assert!(PlayState::parse("a,b,c").is_none());
        assert!(PlayState::parse("list-loop,maybe").is_none());
        assert!(PlayState::parse("nope").is_none());
        // 序列化往返
        let st = PlayState::new(Cycle::ListLoop, true);
        assert_eq!(PlayState::parse(&st.key()), Some(st));
    }

    // Tab 循环轴：四态回绕且保留 shuffle 态
    #[test]
    fn next_cycle_wraps_and_keeps_shuffle() {
        let st = PlayState::new(Cycle::Sequential, true);
        let st = st.next_cycle();
        assert_eq!(st.cycle, Cycle::ListLoop);
        assert!(st.shuffle);
        let st = st.next_cycle();
        assert_eq!(st.cycle, Cycle::SingleLoop);
        let st = st.next_cycle();
        assert_eq!(st.cycle, Cycle::Heart);
        let st = st.next_cycle();
        assert_eq!(st.cycle, Cycle::Sequential);
        assert!(st.shuffle, "切循环轴必须保留随机态");
    }

    // 心动/单曲循环下 shuffle 保留但不生效
    #[test]
    fn effective_shuffle_gated_by_cycle() {
        assert!(PlayState::new(Cycle::Sequential, true).effective_shuffle());
        assert!(PlayState::new(Cycle::ListLoop, true).effective_shuffle());
        assert!(!PlayState::new(Cycle::SingleLoop, true).effective_shuffle());
        assert!(!PlayState::new(Cycle::Heart, true).effective_shuffle());
        assert!(!PlayState::new(Cycle::Sequential, false).effective_shuffle());
    }

    // mpv 三属性按循环轴下发、shuffle 恒 no（#26）
    #[test]
    fn props_follow_cycle_shuffle_always_no() {
        let p = |st: PlayState| {
            let m: std::collections::HashMap<_, _> = st.props().into_iter().collect();
            (
                m["loop-playlist"].to_string(),
                m["loop-file"].to_string(),
                m["shuffle"].to_string(),
            )
        };
        assert_eq!(
            p(PlayState::default()),
            ("no".into(), "no".into(), "no".into())
        );
        assert_eq!(
            p(PlayState::new(Cycle::ListLoop, true)),
            ("inf".into(), "no".into(), "no".into())
        );
        assert_eq!(
            p(PlayState::new(Cycle::SingleLoop, false)),
            ("no".into(), "inf".into(), "no".into())
        );
        assert_eq!(
            p(PlayState::new(Cycle::Heart, true)),
            ("no".into(), "no".into(), "no".into())
        );
        // 随机（顺序+shuffle）回卷（m1217 退出审计 S3）：随机播到尾
        // 不再退出而是回卷续播，loop-playlist 下发 inf
        assert_eq!(
            p(PlayState::new(Cycle::Sequential, true)),
            ("inf".into(), "no".into(), "no".into())
        );
    }

    // mpv stderr 过滤：噪声丢弃、错误/设备行保留
    #[test]
    fn useful_log_filters_noise_keeps_errors() {
        assert!(useful_log("[ao/alsa] device unavailable").is_some());
        assert!(useful_log("failed to open audio device").is_some());
        assert!(useful_log("").is_none());
        assert!(useful_log("  ").is_none());
        assert!(useful_log("memfd_create failed").is_none());
        assert!(useful_log("[ipc_1] Write error").is_none());
        assert!(useful_log("Playing: https://x/1.flac").is_none());
        assert!(useful_log(" (+) Audio --aid=1").is_none());
        assert_eq!(
            useful_log("  [ao/pulse] cannot open  ").as_deref(),
            Some("[ao/pulse] cannot open")
        );
    }

    fn track(lines: Vec<(f64, String)>) -> LyricTrack {
        LyricTrack {
            label: "占位歌名".into(),
            lines,
            id: 0,
            like_count: None,
            red_fetched: false,
            comment_count: None,
            cmt_fetched: false,
        }
    }

    // 网易 lrc 原文/译文同刻成对：主行=原文、副行=译文（分行显示的依据）
    #[test]
    fn paired_lines_split_main_and_translation() {
        let t = track(vec![
            (10.0, "原文行".into()),
            (10.0, "译文行".into()),
            (20.0, "下一句".into()),
        ]);
        let (_, (main, sub)) = current_line(std::slice::from_ref(&t), 0, 10.5).unwrap();
        assert_eq!(main, "原文行");
        assert_eq!(sub.as_deref(), Some("译文行"));
        let (_, (main2, sub2)) = current_line(std::slice::from_ref(&t), 0, 21.0).unwrap();
        assert_eq!(main2, "下一句");
        assert!(sub2.is_none());
    }

    // 无歌词/前奏段回退歌名占位，不带副行
    #[test]
    fn label_fallback_has_no_sub() {
        let t = track(vec![(30.0, "第一句".into())]);
        let (_, (main, sub)) = current_line(std::slice::from_ref(&t), 0, 5.0).unwrap();
        assert_eq!(main, "占位歌名");
        assert!(sub.is_none());
    }

    #[test]
    fn supports_shuffle_truth_table() {
        // 106-R1：真值表唯一来源——顺序/列表循环可随机，单曲循环/心动拒绝
        assert!(Cycle::Sequential.supports_shuffle());
        assert!(Cycle::ListLoop.supports_shuffle());
        assert!(!Cycle::SingleLoop.supports_shuffle());
        assert!(!Cycle::Heart.supports_shuffle());
        // effective_shuffle = shuffle && supports_shuffle（cycle×shuffle 8 组合全覆盖）
        for cycle in [
            Cycle::Sequential,
            Cycle::ListLoop,
            Cycle::SingleLoop,
            Cycle::Heart,
        ] {
            for shuffle in [false, true] {
                let st = PlayState::new(cycle, shuffle);
                assert_eq!(
                    st.effective_shuffle(),
                    shuffle && cycle.supports_shuffle(),
                    "{cycle:?} shuffle={shuffle}"
                );
            }
        }
    }

    #[test]
    fn wraps_around_matches_legacy_near_end() {
        // 106-R2：wraps_around（props 同源派生）≡ 旧 near_end 条件
        // `cycle==ListLoop || effective_shuffle`，cycle×shuffle 全部 8 组合恒等
        for cycle in [
            Cycle::Sequential,
            Cycle::ListLoop,
            Cycle::SingleLoop,
            Cycle::Heart,
        ] {
            for shuffle in [false, true] {
                let st = PlayState::new(cycle, shuffle);
                let legacy = cycle == Cycle::ListLoop || st.effective_shuffle();
                assert_eq!(st.wraps_around(), legacy, "{cycle:?} shuffle={shuffle}");
            }
        }
    }

    #[test]
    fn edge_wrap_only_pure_sequential_is_false() {
        // 106-B5 拍板：仅纯顺序（非 shuffle 的 Sequential）保持 mpv 停尾，
        // 其余 7 组合（列表循环/单曲循环/心动/顺序+随机）按键边界均由 ncm 回卷
        for cycle in [
            Cycle::Sequential,
            Cycle::ListLoop,
            Cycle::SingleLoop,
            Cycle::Heart,
        ] {
            for shuffle in [false, true] {
                let st = PlayState::new(cycle, shuffle);
                let expect = !(cycle == Cycle::Sequential && !shuffle);
                assert_eq!(st.edge_wrap(), expect, "{cycle:?} shuffle={shuffle}");
            }
        }
    }

    #[test]
    fn enters_shuffle_only_on_false_to_true() {
        // 106-R3：ShuffleTail 触发判据——仅「无效/关」→「生效」迁移才洗尾，
        // 与 cycle×shuffle 8 组合的迁移矩阵一致（Tab/S 两处共用此判据）
        let states: Vec<PlayState> = [
            Cycle::Sequential,
            Cycle::ListLoop,
            Cycle::SingleLoop,
            Cycle::Heart,
        ]
        .iter()
        .flat_map(|&c| [false, true].map(|s| PlayState::new(c, s)))
        .collect();
        for before in &states {
            for after in &states {
                let expect = !before.effective_shuffle() && after.effective_shuffle();
                assert_eq!(
                    after.enters_shuffle(*before),
                    expect,
                    "before={before:?} after={after:?}"
                );
            }
        }
    }

    /// 120：link_fresh 是 < > 直跳/Goto 分派的判据——与 refresh_entry TTL
    /// （300s）同源：未取过址/超 TTL → 不新鲜（走 Goto 刷链）；TTL 内 → 直跳
    #[test]
    fn link_fresh_matches_ttl_boundary() {
        let m: std::sync::Mutex<std::collections::HashMap<u64, std::time::Instant>> =
            std::sync::Mutex::new(std::collections::HashMap::new());
        // 未取过址：不新鲜
        assert!(!super::link_fresh(&m, 1));
        // 刚取过址：新鲜
        m.lock().unwrap().insert(1, std::time::Instant::now());
        assert!(super::link_fresh(&m, 1));
        // 超 TTL（301s 前取过）：不新鲜
        m.lock().unwrap().insert(
            2,
            std::time::Instant::now() - std::time::Duration::from_secs(301),
        );
        assert!(!super::link_fresh(&m, 2));
        // TTL 边界内（299s 前）：新鲜
        m.lock().unwrap().insert(
            3,
            std::time::Instant::now() - std::time::Duration::from_secs(299),
        );
        assert!(super::link_fresh(&m, 3));
        // 本地文件/未知 id 与已知 id 互不干扰
        assert!(!super::link_fresh(&m, 999));
    }
}
