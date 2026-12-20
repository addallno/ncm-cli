//! 持久化配置（`~/.config/ncm/config.json`）：`ncm config` 子命令读写
//!
//! 纯字符串键值 + 键白名单，避免手改配置文件：
//! - `download-dir`：默认下载目录（`download -o` / `play -o` 未指定时回退）
//! - `quality`：默认音质（play / download 未指定 `--quality` 时回退；standard/exhigh/lossless/hires）
//! - `download.confirm`：多条目下载前是否需要 y/N 确认（默认 true；`-y` 单次跳过）
//! - `play.download-key`：播放时快捷下载的 mpv 按键（默认 `d`）
//! - `play.heart-symbol`：切曲行「我已收藏」标记符号（默认 `♥`；字体缺字形可换 `♡` 等）
//! - `play.heat-symbol`：切曲行喜欢人数前缀符号（默认 `*`）
//! - `play.show-liked`：切曲行是否显示「我已收藏」标记（默认 true；播放红心歌单时按已收藏显示 ♥）
//! - `play.show-comments`：切曲行是否显示评论总数 `评N`（默认 false，开启后切曲后台补取）
//! - `download.jobs`：默认并发下载数（默认 1，1-16，`-j` 未指定时回退）
//! - `mirror`：解锁音源地址（默认 `127.0.0.1:3000,3100`，`none` 禁用，逗号分隔多候选）
//! - `play.prefetch`：（v0.4.13 起废弃）原分批取址预取首数，首首开播后不再生效，键保留接受旧配置
//! - `profile.<板块>`：板块 → 登录会话 profile 名（`login --profile <名>` 保存的凭据）
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{Map, Value};
use std::path::PathBuf;

/// 可映射会话 profile 的板块名
pub const SECTIONS: &[&str] = &[
    "default",
    "download",
    "play",
    "recommend",
    "roam",
    "search",
    "list",
];

/// 配置文件路径
pub fn config_path() -> std::path::PathBuf {
    crate::session::config_dir().join("config.json")
}

/// (mtime, 配置副本)：mtime 相等即缓存命中
type ConfigCache = (Option<std::time::SystemTime>, Map<String, Value>);

/// 读配置 mtime 缓存（模块级：save/fresh 写盘后主动失效，防 mtime 分辨率
/// 不足同秒命中旧值——并行测试曾因此读到上一个用例的残留配置）
static CONFIG_CACHE: std::sync::LazyLock<std::sync::Mutex<ConfigCache>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new((None, Map::new())));

/// 写盘后主动失效缓存：哨兵 mtime（UNIX_EPOCH）保证不与任何真实文件 mtime 相等
fn invalidate_cache() {
    let mut cache = CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.0 = Some(std::time::UNIX_EPOCH);
    cache.1 = Map::new();
}

/// 读全部配置（不存在或损坏按空配置处理）
/// mtime 缓存：文件未变直接返回内存副本（get/set 高频路径免重复读盘+解析）；
/// stat 每次仍执行——外部手改改变 mtime 自动重载，set/unset/fresh 走 invalidate 主动失效
pub fn load_all() -> Map<String, Value> {
    let path = config_path();
    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let cache_static = &CONFIG_CACHE;
    {
        let cache = cache_static.lock().unwrap_or_else(|e| e.into_inner());
        if cache.0 == mtime {
            return cache.1.clone();
        }
    }
    // 未命中：重载（含损坏处理）并写回缓存
    let loaded = match std::fs::read_to_string(&path) {
        Err(_) => Map::new(), // 首次无配置文件 = 正常默认
        Ok(text) => {
            match serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.as_object().cloned())
            {
                Some(m) => m,
                None => {
                    // 损坏时原先静默回默认（用户改坏配置无从察觉）：警告一次即止
                    //（load_all 被 get/list 高频调用，AtomicBool 防刷屏），仍回默认保持可用
                    static WARNED: std::sync::atomic::AtomicBool =
                        std::sync::atomic::AtomicBool::new(false);
                    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        crate::log::warn(
                            "config",
                            &format!("配置文件损坏，按默认运行: {}", path.display()),
                        );
                    }
                    Map::new()
                }
            }
        }
    };
    let mut cache = CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.0 = mtime;
    cache.1 = loaded.clone();
    loaded
}

/// 落盘（目录 0700、文件 0600，同凭据文件）
fn save(m: &Map<String, Value>) -> Result<()> {
    let dir = crate::session::config_dir();
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("创建配置目录失败: {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let path = config_path();
    std::fs::write(&path, serde_json::to_string_pretty(m)?)
        .with_context(|| format!("写入配置失败: {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    // 写盘成功即主动失效缓存（TODO #22 附带修：mtime 同秒分辨率下曾读到旧缓存）
    invalidate_cache();
    Ok(())
}

/// 键白名单校验
fn validate_key(key: &str) -> Result<()> {
    match key {
        "download-dir" | "play.download-key" | "play.like-key" | "play.unlike-key"
        | "play.trash-key" | "play.heart-symbol" | "play.heat-symbol" | "play.show-liked"
        | "play.show-comments" | "quality" | "download.confirm" | "download.jobs" | "mirror"
        | "play.prefetch" | "default-profile" | "fm.mode" | "fm.scene" | "fm.limit" => Ok(()),
        _ => {
            if let Some(sec) = key.strip_prefix("profile.") {
                if SECTIONS.contains(&sec) {
                    return Ok(());
                }
            }
            bail!(
                "未知配置键 {key}；可用: download-dir, quality, download.confirm, download.jobs, mirror, default-profile, play.download-key, play.like-key, play.unlike-key, play.trash-key, play.heart-symbol, play.heat-symbol, play.show-liked, play.show-comments, play.prefetch, fm.mode, fm.scene, fm.limit, profile.<{}>",
                SECTIONS.join("|")
            )
        }
    }
}

/// 写入配置（拒绝空值；按键拒绝含空白）
pub fn set(key: &str, value: &str) -> Result<()> {
    validate_key(key)?;
    let v = value.trim();
    if v.is_empty() {
        bail!("配置值不能为空");
    }
    if matches!(
        key,
        "play.download-key" | "play.like-key" | "play.unlike-key" | "play.trash-key"
    ) && v.chars().any(char::is_whitespace)
    {
        bail!("按键名不能含空白");
    }
    if key == "fm.mode"
        && !matches!(
            v,
            "DEFAULT"
                | "FAMILIAR"
                | "EXPLORE"
                | "SCENE_RCMD"
                | "CLASSIC"
                | "default"
                | "familiar"
                | "explore"
                | "scene_rcmd"
                | "classic"
        )
    {
        bail!("fm.mode 只能是 DEFAULT/FAMILIAR/EXPLORE/SCENE_RCMD/CLASSIC");
    }
    if key == "fm.limit" {
        let n: u32 = v
            .parse()
            .map_err(|_| anyhow!("fm.limit 只能是 1-50 的整数"))?;
        if !(1..=50).contains(&n) {
            bail!("fm.limit 只能是 1-50 的整数");
        }
    }
    if key == "quality" && !matches!(v, "standard" | "exhigh" | "lossless" | "hires") {
        bail!("音质只能是 standard/exhigh/lossless/hires");
    }
    if key == "download.confirm" && !matches!(v, "true" | "false") {
        bail!("download.confirm 只能是 true/false");
    }
    if matches!(key, "play.show-liked" | "play.show-comments") && !matches!(v, "true" | "false") {
        bail!("{key} 只能是 true/false");
    }
    if matches!(key, "play.heart-symbol" | "play.heat-symbol") && v.chars().any(char::is_whitespace)
    {
        bail!("符号不能含空白");
    }
    if key == "download.jobs" {
        let n: u32 = v
            .parse()
            .map_err(|_| anyhow!("download.jobs 只能是 1-16 的整数"))?;
        if !(1..=16).contains(&n) {
            bail!("download.jobs 只能是 1-16 的整数");
        }
    }
    if key == "play.prefetch" {
        let n: usize = v
            .parse()
            .map_err(|_| anyhow!("play.prefetch 只能是 1-64 的整数"))?;
        if !(1..=64).contains(&n) {
            bail!("play.prefetch 只能是 1-64 的整数");
        }
    }
    if key == "mirror" && v.chars().any(char::is_whitespace) {
        bail!("mirror 地址不能含空白（多个用逗号分隔）");
    }
    let mut m = load_all();
    m.insert(key.to_string(), Value::String(v.to_string()));
    save(&m)
}

/// 读单键（键非法直接报错）
pub fn get(key: &str) -> Result<Option<String>> {
    validate_key(key)?;
    Ok(load_all()
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string))
}

/// 删除单键；返回是否确实存在
pub fn unset(key: &str) -> Result<bool> {
    validate_key(key)?;
    let mut m = load_all();
    let had = m.remove(key).is_some();
    if had {
        save(&m)?;
    }
    Ok(had)
}

/// 列出全部已配置项（按键名排序）
pub fn list() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = load_all()
        .into_iter()
        .filter_map(|(k, val)| val.as_str().map(|s| (k, s.to_string())))
        .collect();
    v.sort();
    v
}

/// 全部可配置键：(键, 默认值, 说明含可选值)——config list 展示含义/默认用（C16）
pub fn all_keys() -> &'static [(&'static str, &'static str, &'static str)] {
    &[
        ("download-dir", "当前目录", "下载目录（绝对/相对路径）"),
        (
            "quality",
            "lossless",
            "默认音质 lossless|exhigh|standard|hires",
        ),
        (
            "download.confirm",
            "true",
            "多条目下载前 y/N 确认 true|false",
        ),
        ("play.download-key", "d", "播放期快捷下载键（单字符）"),
        ("play.like-key", "l", "播放期快捷收藏键（单字符）"),
        ("play.unlike-key", "u", "播放期快捷取消收藏键（单字符）"),
        (
            "play.trash-key",
            "t",
            "播放期「减少推荐」键（单字符，仅漫游）",
        ),
        ("play.heart-symbol", "♥", "红心显示符号"),
        ("play.heat-symbol", "*", "热度显示符号"),
        ("play.show-liked", "true", "显示已喜欢标记 true|false"),
        (
            "play.mode",
            "sequential",
            "初始播放模式 cycle[,shuffle]：sequential|list-loop|single-loop|heart[,shuffle]（旧值 shuffle/random-loop 兼容；默认顺序，播放中 Tab 切换）",
        ),
        ("play.show-comments", "false", "显示评论 true|false"),
        (
            "download.jobs",
            "1",
            "默认并发下载数（≥1，-j 单次指定优先）",
        ),
        (
            "mirror",
            "127.0.0.1:3000,3100",
            "API 镜像地址（逗号分隔 host:port）",
        ),
        ("play.prefetch", "6", "播放预取曲目数"),
        ("default-profile", "", "默认账号 profile（空=首个）"),
        ("fm.mode", "DEFAULT", "私人FM模式 DEFAULT|CLASSIC|FAMILIAR"),
        ("fm.scene", "", "漫游场景过滤（空=全部）"),
        ("fm.limit", "10", "漫游/推荐单次拉取条数"),
    ]
}

/// 默认音质（`quality` 键；未配置回退 lossless）
pub fn default_quality() -> String {
    let q = get("quality")
        .ok()
        .flatten()
        .unwrap_or_else(|| "lossless".to_string());
    // 手改 config.json 可绕过 set 的白名单校验：非法值告警后回退，
    // 否则 quality_br 会 bail 让 download/play 全挂且报错不指向配置文件
    if matches!(q.as_str(), "standard" | "exhigh" | "lossless" | "hires") {
        q
    } else {
        crate::ui::warn(&format!(
            "config quality 非法值「{q}」（只能 standard/exhigh/lossless/hires），已回退 lossless"
        ));
        "lossless".to_string()
    }
}

/// 多条目下载是否需要 y/N 确认（`download.confirm`，默认 true）
pub fn download_confirm() -> bool {
    get("download.confirm").ok().flatten().as_deref() != Some("false")
}

/// 默认下载目录（未配置返回 None）
pub fn download_dir() -> Option<PathBuf> {
    get("download-dir").ok().flatten().map(PathBuf::from)
}

/// 播放快捷下载键（未配置默认 `d`，播放期由 ncm 键盘接管消费，不与 mpv 键冲突）
pub fn play_download_key() -> String {
    get("play.download-key")
        .ok()
        .flatten()
        .unwrap_or_else(|| "d".to_string())
}

/// 播放快捷收藏键（未配置默认 `l`，播放期由 ncm 键盘接管消费，不与 mpv 键冲突）
pub fn play_like_key() -> String {
    get("play.like-key")
        .ok()
        .flatten()
        .unwrap_or_else(|| "l".to_string())
}

/// 播放快捷取消收藏键（未配置默认 `u`，播放期由 ncm 键盘接管消费，不与 mpv 键冲突）
pub fn play_unlike_key() -> String {
    get("play.unlike-key")
        .ok()
        .flatten()
        .unwrap_or_else(|| "u".to_string())
}

/// 播放快捷「踩/减少推荐」键（未配置默认 `t`，仅漫游续播有效）
pub fn play_trash_key() -> String {
    get("play.trash-key")
        .ok()
        .flatten()
        .unwrap_or_else(|| "t".to_string())
}

/// 私人漫游推歌模式（`fm.mode`：DEFAULT/FAMILIAR/EXPLORE/SCENE_RCMD/CLASSIC，未配置默认 DEFAULT）
/// CLASSIC=经典私人FM（同端点不带 mode，m0112 体感排查：FAMILIAR 偏熟悉/心动感）
/// 输出统一大写，与 eapi `/v1/radio/get` 的 mode 参数一致
pub fn fm_mode() -> String {
    let v = get("fm.mode")
        .ok()
        .flatten()
        .unwrap_or_else(|| "DEFAULT".to_string());
    v.to_uppercase()
}

/// 私人漫游场景子模式（`fm.scene`：SCENE_RCMD 时如 EXERCISE/FOCUS/NIGHT_EMO；空=不传）
pub fn fm_scene() -> String {
    get("fm.scene").ok().flatten().unwrap_or_default()
}

/// 私人漫游单次拉取条数（`fm.limit`，1-50；默认 10）
pub fn fm_limit() -> u32 {
    get("fm.limit")
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .filter(|n: &u32| (1..=50).contains(n))
        .unwrap_or(10)
}

/// 切曲行「我已收藏」标记符号（默认 `♥`；Nerd Font 缺字形时可换 `♡`/`❤` 等）
pub fn play_heart_symbol() -> String {
    get("play.heart-symbol")
        .ok()
        .flatten()
        .unwrap_or_else(|| "♥".to_string())
}

/// 切曲行喜欢人数前缀符号（默认 `*`，显示为 `*1.2万`）
pub fn play_heat_symbol() -> String {
    get("play.heat-symbol")
        .ok()
        .flatten()
        .unwrap_or_else(|| "*".to_string())
}

/// 切曲行是否显示「我已收藏」标记（默认 true；播放红心歌单时 overlay 侧强制隐藏）
pub fn play_show_liked() -> bool {
    get("play.show-liked").ok().flatten().as_deref() != Some("false")
}

/// 切曲状态栏是否显示评论总数（默认 false——切曲补取需额外一次 API，按需开启）
pub fn play_show_comments() -> bool {
    get("play.show-comments").ok().flatten().as_deref() == Some("true")
}

/// 默认并发下载数（`download.jobs`，1-16；`-j` 未指定时回退）
pub fn download_jobs() -> u32 {
    get("download.jobs")
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .filter(|n: &u32| (1..=16).contains(n))
        .unwrap_or(1)
}

/// 解锁音源地址（`mirror`，未配置返回 None → 用 mirror.rs 默认/环境变量）
pub fn mirror() -> Option<String> {
    get("mirror").ok().flatten()
}

// （v0.4.13 起废弃）分批取址预取首数：首首开播（只取第 1 首即 spawn mpv）
// 取代了启动批预取，其余曲由 guard 续取流水线（pos+8 窗口）随播随取。
// `play.prefetch` 键保留接受（校验/默认值不变），避免旧 config.toml 报未知键

/// 板块绑定的会话 profile 名（未绑定返回 None → 回退默认凭据）
pub fn profile_for(section: &str) -> Option<String> {
    get(&format!("profile.{section}")).ok().flatten()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 持久化测试共用进程级锁：各测试都改 XDG_CONFIG_HOME，并行会互踩
    pub(crate) static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 各测试用独立目录（同进程内不共用）
    fn fresh(name: &str) {
        let dir = std::env::temp_dir().join(format!("ncm-conf-{name}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &dir);
        let _ = std::fs::remove_file(config_path());
        invalidate_cache();
    }

    #[test]
    fn set_get_unset_roundtrip() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        fresh("roundtrip");
        assert_eq!(get("download-dir").unwrap(), None);
        set("download-dir", "/tmp/music").unwrap();
        assert_eq!(get("download-dir").unwrap().as_deref(), Some("/tmp/music"));
        assert!(unset("download-dir").unwrap());
        assert!(!unset("download-dir").unwrap());
    }

    #[test]
    fn rejects_unknown_key_and_empty_value() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        fresh("reject");
        assert!(set("bogus-key", "x").is_err());
        assert!(set("profile.bogus", "x").is_err());
        assert!(set("download-dir", "  ").is_err());
        set("play.download-key", "x").unwrap();
        assert!(set("play.download-key", "a b").is_err());
        set("play.like-key", "x").unwrap();
        assert!(set("play.like-key", "a b").is_err());
        set("play.unlike-key", "x").unwrap();
        assert_eq!(play_unlike_key(), "x");
        assert!(set("play.unlike-key", "a b").is_err());
    }

    /// 新键：quality / download.confirm 的默认值与取值校验
    #[test]
    fn quality_and_confirm_keys() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        fresh("quality");
        assert_eq!(default_quality(), "lossless");
        assert!(download_confirm());
        set("quality", "hires").unwrap();
        assert_eq!(default_quality(), "hires");
        assert!(set("quality", "ultra").is_err());
        set("download.confirm", "false").unwrap();
        assert!(!download_confirm());
        assert!(set("download.confirm", "no").is_err());
    }

    /// 播放显示符号/收藏标记开关：默认值、取值校验
    #[test]
    fn play_display_keys() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        fresh("play-display");
        assert_eq!(play_heart_symbol(), "♥");
        assert_eq!(play_heat_symbol(), "*");
        assert!(play_show_liked());
        set("play.heart-symbol", "♡").unwrap();
        assert_eq!(play_heart_symbol(), "♡");
        set("play.heat-symbol", "#").unwrap();
        assert_eq!(play_heat_symbol(), "#");
        set("play.show-liked", "false").unwrap();
        assert!(!play_show_liked());
        assert!(set("play.show-liked", "no").is_err());
        assert!(set("play.heart-symbol", "a b").is_err());
        assert!(set("play.heat-symbol", " ").is_err());
    }

    /// 播放踩键与 FM 模式键：默认值与取值校验
    #[test]
    fn trash_and_fm_keys() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        fresh("trash-fm");
        assert_eq!(play_trash_key(), "t");
        assert_eq!(fm_mode(), "DEFAULT");
        assert_eq!(fm_scene(), "");
        assert_eq!(fm_limit(), 10);
        set("play.trash-key", "x").unwrap();
        assert_eq!(play_trash_key(), "x");
        assert!(set("play.trash-key", "a b").is_err());
        set("fm.mode", "explore").unwrap();
        assert_eq!(fm_mode(), "EXPLORE");
        assert!(set("fm.mode", "random").is_err());
        set("fm.scene", "EXERCISE").unwrap();
        assert_eq!(fm_scene(), "EXERCISE");
        set("fm.limit", "3").unwrap();
        assert_eq!(fm_limit(), 3);
        assert!(set("fm.limit", "0").is_err());
        assert!(set("fm.limit", "51").is_err());
        assert!(set("fm.limit", "x").is_err());
    }

    /// 评论数显示开关：默认关闭，配置 true 才开；取值校验 true/false
    #[test]
    fn play_show_comments_key() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        fresh("play-comments");
        assert!(!play_show_comments());
        set("play.show-comments", "true").unwrap();
        assert!(play_show_comments());
        set("play.show-comments", "false").unwrap();
        assert!(!play_show_comments());
        assert!(set("play.show-comments", "yes").is_err());
    }

    /// 新键 mirror / play.prefetch / download.jobs：默认值与取值校验
    #[test]
    fn mirror_prefetch_jobs_keys() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        fresh("mirror-prefetch-jobs");
        assert_eq!(mirror(), None);
        // play.prefetch 键保留接受（v0.4.13 起 play_prefetch() 已删、首首开播
        // 取代启动批预取），此处只验证键仍可读写不报未知
        assert_eq!(get("play.prefetch").ok().flatten(), None);
        assert_eq!(download_jobs(), 1);
        set("mirror", "127.0.0.1:3000,127.0.0.1:3100").unwrap();
        assert_eq!(mirror().as_deref(), Some("127.0.0.1:3000,127.0.0.1:3100"));
        set("mirror", "none").unwrap();
        assert_eq!(mirror().as_deref(), Some("none"));
        assert!(set("mirror", "a b").is_err());
        set("play.prefetch", "12").unwrap();
        assert_eq!(get("play.prefetch").ok().flatten().as_deref(), Some("12"));
        assert!(set("play.prefetch", "0").is_err());
        assert!(set("play.prefetch", "65").is_err());
        assert!(set("play.prefetch", "x").is_err());
        set("download.jobs", "8").unwrap();
        assert_eq!(download_jobs(), 8);
        assert!(set("download.jobs", "17").is_err());
        assert!(set("download.jobs", "0").is_err());
        assert!(set("download.jobs", "x").is_err());
    }

    #[test]
    fn defaults() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        fresh("defaults");
        assert_eq!(play_download_key(), "d");
        assert!(download_dir().is_none());
        assert!(profile_for("download").is_none());
        set("profile.download", "vip").unwrap();
        assert_eq!(profile_for("download").as_deref(), Some("vip"));
        let mut all = list();
        assert_eq!(all.len(), 1);
        assert_eq!(all.remove(0).0, "profile.download");
    }
}
