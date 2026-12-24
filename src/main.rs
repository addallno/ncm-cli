//! ncm — 网易云音乐统一命令行工具（搜索 / 下载 / 歌词）
mod api;
mod config;
mod crypto;
mod dns;
mod download;
mod help;
mod log;
mod lrc;
mod mirror;
mod model;
mod player;
mod retry;
mod searchtype;
mod session;
mod source;
mod tags;
mod ui;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Instant;

use api::Ncm;
use lrc::LRC_DEFAULT;
use model::{first_artist, hms, resolve_list, resolve_target, sanitize, Track};

#[derive(Parser)]
#[command(
    name = "ncm",
    version,
    about = "ncm — 网易云音乐搜索/下载/歌词工具",
    long_about = None,
    subcommand_value_name = "command"
)]
pub(crate) struct Cli {
    /// 禁用彩色输出，NO_COLOR 同效
    #[arg(long, global = true)]
    no_color: bool,
    /// pyncm 会话文件，NCM_SESSION 同效
    #[arg(long, global = true, value_name = "file")]
    session: Option<PathBuf>,
    /// 登录 Cookie 字符串，NCM_COOKIE 同效
    #[arg(long, global = true, value_name = "str")]
    cookie: Option<String>,
    /// 解锁音源服务地址，NCM_MIRROR 同效，none 禁用
    #[arg(long, global = true, value_name = "url")]
    mirror: Option<String>,
    /// 指定 profile 名，优先级高于板块绑定
    #[arg(short = 'u', long = "user", global = true, value_name = "name")]
    user: Option<String>,
    /// 详细日志输出到终端，日志位置仅此模式打印
    #[arg(short = 'v', long = "verbose", global = true)]
    verbose: bool,
    #[command(subcommand)]
    cmd: Option<Commands>,
}

/// recommend 的推荐位枚举（clap ValueEnum 自动列出可能值）
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq)]
pub enum RecKind {
    /// 每日推荐歌曲
    Daily,
    /// 官方榜单
    Toplist,
    /// 私人FM 首批曲目
    Fm,
    /// 私人雷达歌单
    Radar,
}

#[derive(Subcommand)]
enum Commands {
    /// 搜索并列出表格
    Search {
        /// 搜索关键词，可多个自动合并
        #[arg(required = true, value_name = "关键词")]
        keyword: Vec<String>,
        /// 搜索类型，逗号分隔，数字或别名
        #[arg(value_name = "types", 
            short = 't',
            long = "type",
            value_delimiter = ',',
            value_parser = searchtype::parse_type_token,
            default_value = "1",
            long_help = searchtype::TYPE_HELP
        )]
        types: Vec<u32>,
        /// 输出总条数，0 为全部
        #[arg(value_name = "n", short = 'n', long, default_value_t = 10)]
        limit: u32,
        #[command(flatten)]
        opts: ViewArgs,
    },
    /// 下载歌曲、歌单或专辑
    #[command(name = "download", visible_alias = "dl")]
    Download {
        /// 歌曲ID / 歌单·专辑·歌手链接 / list.123 / 关键词
        #[arg(value_name = "id|link|kw")]
        targets: Vec<String>,
        /// 下载每日推荐，可与其它目标叠加
        #[arg(long)]
        daily: bool,
        #[command(flatten)]
        opts: DownloadArgs,
    },
    /// 管理我的歌单
    #[command(visible_alias = "pl")]
    #[command(subcommand_value_name = "command")]
    Playlist {
        #[command(subcommand)]
        action: Option<PlaylistAction>,
    },
    /// 喜欢或取消喜欢歌曲
    Like {
        /// 歌曲 ID / 链接，可多个
        #[arg(value_name = "id|link")]
        ids: Vec<String>,
        /// 取消喜欢，从红心歌单移除
        #[arg(long)]
        unlike: bool,
    },
    /// 列出首页推荐歌曲
    Recommend {
        /// 推荐位，逗号分隔：daily 每日推荐 / toplist 榜单 / fm 私人FM / radar 私人雷达
        #[arg(
            value_name = "types",
            short = 't',
            long = "type",
            value_delimiter = ',',
            default_value = "daily"
        )]
        types: Vec<crate::RecKind>,
        /// 输出总条数，0 为全部
        #[arg(value_name = "n", short = 'n', long, default_value_t = 10)]
        limit: u32,
        #[command(flatten)]
        opts: ViewArgs,
    },
    /// 管理登录凭据
    Login {
        /// pyncm 会话文件，与 --cookie 二选一
        #[arg(long, value_name = "file")]
        session: Option<PathBuf>,
        /// Cookie 字符串，如 "MUSIC_U=xxx; __csrf=yyy"
        #[arg(long, value_name = "str")]
        cookie: Option<String>,
        /// 登出：删除已保存的凭据
        #[arg(long)]
        logout: bool,
        /// 会话 profile 名，多账号用，保存于 sessions.json
        #[arg(long, value_name = "名称")]
        profile: Option<String>,
    },
    /// 持久化配置
    #[command(subcommand_value_name = "command")]
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// 查询歌曲歌单歌词评论
    #[command(subcommand_value_name = "command")]
    Info {
        #[command(subcommand)]
        action: InfoAction,
    },
    /// 生成 shell 自动补全脚本
    Completions {
        /// 目标 shell
        #[arg(value_name = "shell")]
        shell: clap_complete::Shell,
    },
    /// 显示版本号
    Version,
    /// 每日签到
    Sign {
        /// 网页端签到 +1 经验，默认移动端 +4
        #[arg(long)]
        web: bool,
    },
    /// 播放歌曲队列
    Play {
        /// 歌曲 ID、链接或关键词，可多个按序拼接
        #[arg(value_name = "id|link|kw")]
        target: Vec<String>,
        /// 播放每日推荐队列，可与其它目标叠加
        #[arg(help_heading = "队列", long)]
        daily: bool,
        /// 从文件读取目标列表，每行一个
        #[arg(short = 'f', long, value_name = "file")]
        file: Option<PathBuf>,
        /// 段落选举（逗号分多段按书写序拼接）：N 前 N、A-B 区间、A* 到尾、
        /// $N 末尾 N、~块 反转、* 全部（如 2-47,~30、*9,16*）
        /// 段尾可加 [search:词] 内容过滤、[dur:1h] 时长截断
        #[arg(help_heading = "队列", short = 'r', long = "range", alias = "limit",
            default_value = "0", value_parser = model::parse_range, value_name = "range")]
        limit: model::RangeSpec,
        /// 初始播放模式 cycle[,shuffle] 或 heart:KEY：KEY 为起始曲 id 或只在我喜欢列表内搜索的关键词
        #[arg(help_heading = "队列", short = 'T', long = "mode", value_name = "mode",
            value_parser = |s: &str| if player::PlayState::parse(s).is_some() {
                Ok(s.to_string())
            } else {
                Err("须为 cycle[,shuffle]（如 list-loop,shuffle）或旧值 shuffle/random-loop".to_string())
            })]
        mode: Option<String>,
        /// 指定播放器程序，探测 NCM_PLAYER、mpv、ffplay
        #[arg(help_heading = "播放器", long, value_name = "cmd")]
        player: Option<String>,
        /// 音质，取值 lossless、standard、exhigh、hires
        #[arg(value_name = "quality", help_heading = "播放器", long, value_parser = ["lossless", "standard", "exhigh", "hires"])]
        quality: Option<String>,
        /// 只输出播放队列 JSON，不调用播放器
        #[arg(help_heading = "输出与保存", long)]
        json: bool,
        /// 播放前先下载到本地并播放本地文件
        #[arg(help_heading = "输出与保存", long)]
        save: bool,
        /// 下载目录，未指定取 config download-dir
        #[arg(help_heading = "输出与保存", short = 'o', long, value_name = "目录")]
        output: Option<PathBuf>,
        /// 不显示滚动歌词
        #[arg(help_heading = "播放器", long = "no-lyric")]
        no_lyric: bool,
        /// 播放漫游，队列将尽时自动接私人FM续播
        #[arg(help_heading = "队列", long)]
        roam: bool,
        /// 透传给播放器的参数，经 -- 分隔置于最后
        #[arg(help_heading = "播放器", last = true, value_name = "args")]
        player_args: Vec<std::ffi::OsString>,
    },
}

/// ncm info 查询族（noun 子命令，仿 gh 组织方式）
#[derive(Subcommand)]
enum InfoAction {
    /// 查看歌曲详情
    Song {
        /// 歌曲 ID / 链接 / 关键词
        #[arg(value_name = "id|link|kw")]
        target: String,
        /// 机器可读的 JSON 输出
        #[arg(long)]
        json: bool,
    },
    /// 列出歌单曲目
    Playlist {
        /// 歌单 ID / 链接
        #[arg(value_name = "id|link")]
        target: String,
        /// 只列出前 N 首，0 为全部
        #[arg(value_name = "n", short = 'n', long, default_value_t = 0)]
        limit: u32,
        #[command(flatten)]
        opts: ViewArgs,
    },
    /// 列出专辑曲目
    Album {
        /// 专辑 ID / 链接
        #[arg(value_name = "id|link")]
        target: String,
        /// 只列出前 N 首，0 为全部
        #[arg(value_name = "n", short = 'n', long, default_value_t = 0)]
        limit: u32,
        #[command(flatten)]
        opts: ViewArgs,
    },
    /// 列出歌手作品
    Artist {
        /// 歌手 ID / 链接
        #[arg(value_name = "id|link")]
        target: String,
        /// 只列出前 N 首，0 为全部
        #[arg(value_name = "n", short = 'n', long, default_value_t = 0)]
        limit: u32,
        #[command(flatten)]
        opts: ViewArgs,
    },
    /// 输出 LRC 歌词
    Lyric {
        /// 歌曲 ID / 链接 / 关键词
        #[arg(value_name = "id|link|kw")]
        target: String,
    },
    /// 歌曲热门评论
    Comment {
        /// 歌曲 ID / 链接
        #[arg(value_name = "id|link")]
        target: String,
        /// 显示前 N 条热门评论
        #[arg(value_name = "n", short = 'n', long, default_value_t = 10)]
        limit: u32,
        #[command(flatten)]
        opts: ViewArgs,
    },
    /// 查看 MV 详情与播放地址
    Mv {
        /// MV ID
        #[arg(value_name = "id")]
        id: u64,
        /// 清晰度：240/480/720/1080
        #[arg(long, default_value_t = 1080, value_name = "res", value_parser = clap::builder::TypedValueParser::map(clap::builder::PossibleValuesParser::new(["240", "480", "720", "1080"]), |s: String| s.parse::<u32>().unwrap()))]
        res: u32,
        /// 用 mpv 播放该 MV
        #[arg(long)]
        play: bool,
        /// 机器可读的 JSON 输出
        #[arg(long)]
        json: bool,
    },
    /// 列出云盘歌曲
    Cloud {
        /// 最多条数
        #[arg(value_name = "n", short = 'n', long, default_value_t = 30)]
        limit: u32,
        /// 翻页偏移
        #[arg(long, default_value_t = 0, value_name = "offset")]
        offset: u32,
        #[command(flatten)]
        opts: ViewArgs,
    },
    /// 列出收藏的专辑歌手
    Subs {
        /// 类型，逗号分隔：album 专辑 / artist 歌手
        #[arg(
            value_name = "types",
            short = 't',
            long = "type",
            value_delimiter = ',',
            default_value = "album,artist"
        )]
        types: Vec<String>,
        /// 每类最多条数
        #[arg(value_name = "n", short = 'n', long, default_value_t = 30)]
        limit: u32,
        #[command(flatten)]
        opts: ViewArgs,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// 写入配置项
    Set {
        /// 配置键名
        #[arg(value_name = "key")]
        key: String,
        /// 配置值
        #[arg(value_name = "value")]
        value: String,
    },
    /// 读取单个配置项
    Get {
        /// 配置键
        #[arg(value_name = "key")]
        key: String,
    },
    /// 列出全部已配置项
    List,
    /// 删除配置项
    Unset {
        /// 配置键
        #[arg(value_name = "key")]
        key: String,
    },
}

/// 歌单管理子命令
#[derive(Subcommand)]
enum PlaylistAction {
    /// 列出我的歌单
    List {
        /// 最多显示数量，0 为全部
        #[arg(value_name = "n", short = 'n', long, default_value_t = 50)]
        limit: u32,
        #[command(flatten)]
        opts: ViewArgs,
    },
    /// 新建歌单
    Create {
        /// 歌单名
        #[arg(value_name = "名称")]
        name: String,
    },
    /// 删除歌单，含全部歌曲不可恢复
    Delete {
        /// 歌单名或 ID，默认我喜欢的音乐
        #[arg(value_name = "名或id")]
        target: Option<String>,
        /// 跳过确认直接删除
        #[arg(long)]
        force: bool,
    },
    /// 歌单改名
    Rename {
        /// 新名称
        #[arg(value_name = "新名")]
        name: String,
        /// 歌单名或 ID，默认我喜欢的音乐
        #[arg(value_name = "名或id")]
        target: Option<String>,
    },
    /// 添加歌曲到歌单
    Add {
        /// 歌曲 ID / 链接，可多个
        #[arg(value_name = "id|link")]
        ids: Vec<String>,
        /// 目标歌单名或 ID，默认我喜欢的音乐
        #[arg(short = 'p', long = "playlist", value_name = "名或id")]
        playlist: Option<String>,
    },
    /// 从歌单移除歌曲
    Remove {
        /// 歌曲 ID，可多个
        #[arg(value_name = "id")]
        ids: Vec<u64>,
        /// 目标歌单名或 ID，默认我喜欢的音乐
        #[arg(short = 'p', long = "playlist", value_name = "名或id")]
        playlist: Option<String>,
    },
}

/// 浏览类命令（search/list/daily/playlists）的通用输出选项
#[derive(Args, Clone)]
struct ViewArgs {
    /// 机器可读的 JSON 输出
    #[arg(long)]
    json: bool,
    /// 静默：隐藏过程输出，仅保留表格/JSON
    #[arg(short = 'q', long)]
    quiet: bool,
}

#[derive(Args, Clone)]
struct DownloadArgs {
    /// 关键词候选取前 N 首，TTY 可交互选择
    #[arg(
        value_name = "n",
        help_heading = "选择",
        short = 'n',
        long,
        default_value_t = 10
    )]
    limit: u32,
    /// 音频输出目录，未指定取 config download-dir
    #[arg(help_heading = "输出", short = 'o', long, value_name = "目录")]
    output: Option<PathBuf>,
    /// 歌词输出目录，可重复指定，默认与音频同目录
    #[arg(help_heading = "歌词", long = "lrc-dir", value_name = "目录")]
    lrc_dir: Vec<PathBuf>,
    /// 要下载的歌词类型，逗号分隔
    #[arg(value_name = "lrcs", help_heading = "歌词", long, default_value = LRC_DEFAULT)]
    lrcs: String,
    /// 不下载任何歌词
    #[arg(help_heading = "歌词", long = "no-lrc")]
    no_lrc: bool,
    /// 只下载歌词，不保存音频
    #[arg(help_heading = "歌词", long = "only-lrc", alias = "lyric-only")]
    only_lrc: bool,
    /// 音质，取值 standard、exhigh、lossless、hires
    #[arg(value_name = "quality", help_heading = "输出", long)]
    quality: Option<String>,
    /// 静默：隐藏进度动画与过程输出，仅保留结果
    #[arg(help_heading = "执行", short = 'q', long)]
    quiet: bool,
    /// 预演：取址并报告将写入的文件，不实际下载
    #[arg(help_heading = "执行", long)]
    dry_run: bool,
    /// 文件名模板
    #[arg(
        value_name = "template",
        help_heading = "输出",
        short = 't',
        long,
        default_value = "{artists} - {track}"
    )]
    template: String,
    /// 跳过已存在的音频文件
    #[arg(
        help_heading = "输出",
        long = "skip-existing",
        visible_alias = "no-overwrites"
    )]
    skip_existing: bool,
    /// 允许下载 30 秒试听片段
    #[arg(help_heading = "输出", long = "allow-trial")]
    allow_trial: bool,
    /// 按歌手维度解析目标
    #[arg(help_heading = "选择", short = 'a', long = "artist", alias = "ar")]
    artist: bool,
    /// 机器可读的 JSON 输出
    #[arg(long)]
    json: bool,
    /// 按编号选择要下载的项：1,3、5-8、1-、all，可加 [search:词]/[dur:1h] 修饰
    #[arg(value_name = "n", help_heading = "选择", short = 'd', long)]
    download: Option<String>,
    /// 并发下载数，未指定回退 config download.jobs
    #[arg(value_name = "jobs", help_heading = "执行", short = 'j', long, value_parser = clap::value_parser!(u32).range(1..=16))]
    jobs: Option<u32>,
    /// 多条目下载时跳过 y/N 确认
    #[arg(help_heading = "执行", short = 'y', long)]
    yes: bool,
    /// 下载完成后导出 M3U 播放列表
    #[arg(help_heading = "输出", long, value_name = "文件")]
    m3u: Option<PathBuf>,
}

fn quality_br(q: &str) -> Result<u64> {
    match q {
        "standard" => Ok(128_000),
        "exhigh" => Ok(320_000),
        "lossless" => Ok(999_000),
        "hires" => Ok(1_920_000),
        _ => bail!("未知音质 \"{q}\"，可用: standard/exhigh/lossless/hires"),
    }
}

/// 预估用均码（非请求峰值）：lossless/hires 实走第三方 FLAC，均码约 0.9Mbps
/// （m0112 实测 hires 预估 103.7MB vs 实际 47.8MB，峰值 1.92M 虚高约 2.2×）
fn quality_est_br(q: &str) -> u64 {
    match q {
        "standard" => 128_000,
        "exhigh" => 320_000,
        "lossless" | "hires" => 900_000,
        _ => 900_000,
    }
}

fn normalize_quality(q: &str) -> &'static str {
    match q {
        "lossless" => "lossless",
        "standard" => "standard",
        "exhigh" => "exhigh",
        "hires" => "hires",
        _ => "lossless",
    }
}

/// 单曲处理结果
struct ItemResult {
    title: String,
    artists: String,
    audio: Option<String>,
    lrc: usize,
    bytes: u64,
    skipped: Option<String>,
    error: Option<String>,
    /// 歌词接口失败原因（音频成功时也报告）
    lrc_err: Option<String>,
    source: String,
    /// 曲长（毫秒，M3U EXTINF 用）
    duration_ms: u64,
}

/// 取播放地址：lossless 先第三方，再回退官方；返回 (row, source, reason, kind)
/// 官方返回是否不完整：无地址或仅 30s 试听
fn row_incomplete(row: &Value) -> bool {
    row["url"].as_str().unwrap_or("").is_empty() || !row["freeTrialInfo"].is_null()
}

/// 第三方直连源兜底：成功写 row/source 并清 last_err，失败把错误并入 last_err
async fn tp_fallback(
    ncm: &Ncm,
    id: u64,
    row: &mut Value,
    source: &mut String,
    last_err: &mut String,
) {
    let (url, name, err) = source::resolve_lossless(ncm, id).await;
    if let Some(url) = url {
        // br=0 表示未知：下载侧跳过码率体积下界校验，播放侧不显示音质
        *row = json!({"url": url, "br": 0u64});
        *source = name.to_string();
        last_err.clear();
    } else if !err.trim().is_empty() {
        *last_err = if last_err.trim().is_empty() {
            format!("第三方源失败: {err}")
        } else {
            format!("{last_err}；第三方源失败: {err}")
        };
    }
}

/// 本地 mirror 解锁服务兜底（语义同 tp_fallback）
/// 从歌曲 json 三处兼容取 picUrl（al/album/picUrl），空串视为缺失
fn pick_pic_url(song: &Value) -> Option<&str> {
    song["al"]["picUrl"]
        .as_str()
        .or_else(|| song["album"]["picUrl"].as_str())
        .or_else(|| song["picUrl"].as_str())
        .filter(|u| !u.is_empty())
}

async fn mirror_fallback(id: u64, row: &mut Value, source: &mut String, last_err: &mut String) {
    match mirror::match_url(id).await {
        Ok((url, src)) => {
            *row = json!({"url": url, "br": 0u64});
            *source = format!("mirror·{src}");
            last_err.clear();
        }
        Err(e) => {
            let msg = format!("mirror: {e}");
            *last_err = if last_err.trim().is_empty() {
                msg
            } else {
                format!("{last_err}；{msg}")
            };
        }
    }
}

async fn fetch_row(
    ncm: &Ncm,
    vip: Option<&Ncm>,
    id: u64,
    quality: &str,
    allow_trial: bool,
    wanted_flac: bool,
    // 播放场景 true：先本地 mirror（快起播，低质可接受）再第三方；下载 false：先第三方保音质
    mirror_first: bool,
) -> (Option<Value>, String, String, &'static str) {
    let mut row = Value::Null;
    // 未初始化声明：下方所有路径（竞速两分支/非无损分支）都会赋值
    let mut source: String;
    let mut last_err = String::new();

    let br = quality_br(quality).unwrap_or(999_000);

    if wanted_flac {
        // 竞速（m1196 取址提速）：官方 player_url 与第三方无损（resolve_lossless
        // 内部已三源 select_all）并行发出，先回且完整者赢——原为串行（无损全链
        // 失败才试官方），感知耗时 = 两链之和；竞速 = 较短者。先回者不完整
        //（无版权/仅试听）时继续等另一路，都不完整走下方 VIP/mirror 兜底。
        // 官方先回完整时 source=官方（原无损优先会用第三方源，两者同为 flac
        // 999000 音质，取更快者即本改动的意义）
        let off = Box::pin(async {
            match ncm.player_url(id, br).await {
                Ok(r) => (r, String::new()),
                Err(e) => (Value::Null, format!("官方: {e}")),
            }
        });
        let loss = Box::pin(source::resolve_lossless(ncm, id));
        match futures_util::future::select(off, loss).await {
            futures_util::future::Either::Left(((orow, oerr), loss_rest)) => {
                if !row_incomplete(&orow) {
                    row = orow;
                    source = "官方".into();
                } else {
                    // 官方先回但不完整：等第三方无损兜底
                    let (url, name, lerr) = loss_rest.await;
                    if let Some(url) = url {
                        row = json!({"url": url, "br": 999_000});
                        source = name.to_string();
                        if !oerr.trim().is_empty() {
                            last_err = oerr;
                        }
                    } else {
                        row = orow; // 不完整的官方结果留给下方 VIP/mirror 兜底
                        source = "官方".into();
                        last_err = if lerr.trim().is_empty() {
                            oerr
                        } else if oerr.trim().is_empty() {
                            lerr
                        } else {
                            format!("{oerr}；{lerr}")
                        };
                    }
                }
            }
            futures_util::future::Either::Right(((url, name, lerr), off_rest)) => {
                if let Some(url) = url {
                    row = json!({"url": url, "br": 999_000});
                    source = name.to_string();
                } else {
                    // 第三方先回但全失败：等官方
                    last_err = lerr;
                    let (orow, oerr) = off_rest.await;
                    row = orow;
                    source = "官方".into();
                    if !oerr.trim().is_empty() {
                        last_err = if last_err.trim().is_empty() {
                            oerr
                        } else {
                            format!("{last_err}；{oerr}")
                        };
                    }
                }
            }
        }
    } else {
        // 非无损场景：官方单一主源（原样，语义不变）
        match ncm.player_url(id, br).await {
            Ok(r) => row = r,
            Err(e) => last_err = format!("官方: {e}"),
        }
        source = "官方".into();
    }

    // 兜底（m1196 统一提出）：官方与无损已在上方试过——VIP 换号 / mirror /
    // 第三方按 mirror_first 场景顺序补位。原 `row.is_null()` 块改判
    // row_incomplete：竞速先回的不完整官方结果也要能进兜底，且不再重复发官方
    if row_incomplete(&row) {
        // 当前账号取不到（无版权/-110 需 VIP/仅试听）且有 VIP 备用号：换号重取一次
        if let Some(v) = vip.filter(|_| row_incomplete(&row)) {
            match v.player_url(id, br).await {
                Ok(r) if !row_incomplete(&r) => {
                    row = r;
                    source = "官方·VIP".into();
                    last_err.clear();
                }
                Ok(_) => {}
                Err(e) => {
                    let msg = format!("VIP号官方: {e}");
                    last_err = if last_err.trim().is_empty() {
                        msg
                    } else {
                        format!("{last_err}；{msg}")
                    };
                }
            }
        }

        // 官方无地址（无版权/-110 需 VIP）或仅 30s 试听 → 按场景顺序兜底
        let official_bad = row_incomplete(&row);
        if official_bad && mirror_first && mirror::enabled() {
            mirror_fallback(id, &mut row, &mut source, &mut last_err).await;
        }
        // 第三方源（lossless 竞速已在上方试过，不重复）
        if official_bad && row_incomplete(&row) && !wanted_flac {
            tp_fallback(ncm, id, &mut row, &mut source, &mut last_err).await;
        }
        // 第三方未提供完整音源 → 本地 mirror 兜底（下载场景顺序在后）
        if official_bad && row_incomplete(&row) && mirror::enabled() && !mirror_first {
            mirror_fallback(id, &mut row, &mut source, &mut last_err).await;
        }
    }

    if row["url"].as_str().unwrap_or("").is_empty() {
        let code = row["code"].as_i64();
        let detail = code.map(|c| format!("（{c}）")).unwrap_or_default();
        let why = match code {
            Some(-110) => "需要 VIP",
            Some(-111) | Some(404) => "无版权或已下架",
            _ => "官方无版权或需 VIP",
        };
        let mut hint = format!("{why}{detail}");
        if !last_err.trim().is_empty() {
            hint.push_str(&format!("，第三方源失败: {last_err}"));
        }
        if !mirror::enabled() {
            hint.push_str(
                "；--mirror/NCM_MIRROR 接解锁服务可解锁（npx @neteasecloudmusicapienhanced/unblockmusic-utils）",
            );
        }
        return (None, source, hint, "unavailable");
    }
    if !row["freeTrialInfo"].is_null() {
        if !allow_trial {
            let start = row["freeTrialInfo"]["start"].as_i64().unwrap_or(0);
            let end = row["freeTrialInfo"]["end"].as_i64().unwrap_or(0);
            return (
                None,
                source,
                format!("试听片段 {start}-{end} 秒（--allow-trial 可下载）"),
                "trial",
            );
        }
        if !source.ends_with("试听") {
            source.push_str("·试听");
        }
        // 第三方源与本地 mirror 都没拿到完整音源时标注，避免看起来像"没走兜底"
        if !last_err.trim().is_empty() {
            source.push_str("（无完整源）");
        }
    }
    (Some(row), source, String::new(), "ok")
}

/// 处理单曲：取址 → 下载音频（可选）→ 写标签 → 写歌词
#[allow(clippy::too_many_arguments)]
async fn download_one(
    ncm: &Ncm,
    song: &Value,
    opts: &DownloadArgs,
    lrc_kinds: &[&'static str],
    quality: &str,
    output: &std::path::Path,
    lrc_dirs: &[PathBuf],
    index: usize,
    total: usize,
) -> ItemResult {
    let track = Track::from_json(song);
    let name = track.render_name(&opts.template);
    let label = ui::truncate_width(
        &format!("[{index}/{total}] {} - {}", track.title, track.artists),
        72,
    );
    ui::step(&label);

    let mut result = ItemResult {
        title: track.title.clone(),
        artists: track.artists.clone(),
        audio: None,
        lrc: 0,
        bytes: 0,
        skipped: None,
        error: None,
        lrc_err: None,
        source: "—".into(),
        duration_ms: track.duration_ms,
    };

    let mut row = Value::Null;
    let mut source = "—".to_string();
    // skip-existing 判定提到取址前：重复下载从 1-4 次 RTT → O(1) stat（C P0）
    if !opts.only_lrc && opts.skip_existing {
        let audio_base = output.join(sanitize(&name));
        if ["mp3", "flac", "m4a", "wav", "ogg"]
            .iter()
            .any(|e| crate::download::append_ext(&audio_base, e).exists())
        {
            result.skipped = Some("文件已存在".into());
            return result;
        }
    }
    if !opts.only_lrc {
        let spin = ui::Spinner::start(format!("取址 · {}", track.title));
        let (r, src, reason, kind) = fetch_row(
            ncm,
            None, // download 启动时已整会话选 VIP profile，无需逐曲换号
            track.id,
            quality,
            opts.allow_trial,
            matches!(quality, "lossless" | "hires"),
            false, // 下载：第三方保音质优先，mirror 兜底
        )
        .await;
        spin.stop();
        match r {
            Some(v) => {
                row = v;
                source = src;
            }
            None => {
                if kind == "trial" {
                    result.skipped = Some(reason);
                } else {
                    result.error = Some(reason);
                }
                return result;
            }
        }
    }

    let expect_ms = if opts.allow_trial {
        0
    } else {
        row["time"].as_u64().unwrap_or(track.duration_ms)
    };
    let expect_br = row["br"]
        .as_u64()
        .unwrap_or_else(|| quality_br(quality).unwrap_or(999_000));

    if !opts.only_lrc {
        let audio_base = output.join(sanitize(&name));
        // skip-existing 已在取址前判定（见上），此处只算路径供 dry-run/下载用

        if opts.dry_run {
            // TTY 下按屏宽截断防折行打乱表格（管道保持全宽便于机器读取）
            let line = format!(
                "[dry-run] {} - {} | 目标: {} | 源: {} | 音质: {}",
                track.title,
                track.artists,
                audio_base.display(),
                source,
                quality
            );
            let line = if ui::is_tty() {
                ui::truncate_width(&line, ui::term_width().saturating_sub(1))
            } else {
                line
            };
            println!("{line}");
            return result;
        }

        let url = row["url"].as_str().unwrap_or("").to_string();
        let mut spin = ui::Spinner::start("校验链接 · 准备下载");
        let spin_flag = spin.stop_flag();
        let mut live = ui::Live::new();
        let started = Instant::now();
        let mut first_progress = true;
        let mut last_bucket: i32 = -1;
        // tty 进度行 150ms 节流（初值回拨 1s 保证首帧即画）：chunk 回调 20-60 次/s，
        // 6-7 帧/s 已足够流畅，免每 chunk 一次 ioctl/分配/写（C 优化报告 18）
        let mut last_draw = Instant::now() - std::time::Duration::from_secs(1);

        let mut cb = |done: u64, total_bytes: u64| {
            if first_progress {
                use std::sync::atomic::Ordering;
                spin_flag.store(true, Ordering::Relaxed);
                first_progress = false;
            }
            let bucket = if total_bytes > 0 {
                (done as f64 / total_bytes as f64 * 4.0) as i32
            } else {
                0
            };
            let is_final = total_bytes > 0 && done >= total_bytes;
            let force = !ui::is_tty() && (bucket != last_bucket || is_final);
            let tty_draw = ui::is_tty()
                && (is_final || last_draw.elapsed() >= std::time::Duration::from_millis(150));
            if tty_draw || force {
                if tty_draw {
                    last_draw = Instant::now();
                }
                last_bucket = bucket;
                let text = ui::progress_line(done, total_bytes, started);
                live.update(&text, force);
            }
            // 并发共享进度行（C6b）：上报聚合器，非激活时零开销
            ui::shared_report(index, done, total_bytes);
        };

        let download_result = download::download_audio(
            ncm,
            &url,
            &audio_base,
            expect_ms,
            if expect_ms > 0 { Some(expect_br) } else { None },
            &mut cb,
        )
        .await;
        spin.shutdown();
        live.finish();

        let path = match download_result {
            Ok((p, _)) => p,
            Err(why) => {
                // 校验失败时降级 standard 重试一次（对应 musicdl 的逐音质重试）
                if quality != "standard" && why.contains("校验失败") {
                    match ncm.player_url(track.id, 128_000).await {
                        Ok(row2)
                            if !row2["url"].as_str().unwrap_or("").is_empty()
                                && row2["freeTrialInfo"].is_null() =>
                        {
                            let retry_ms = row2["time"].as_u64().unwrap_or(expect_ms);
                            let retry_br = row2["br"].as_u64().unwrap_or(128_000);
                            let retry_url = row2["url"].as_str().unwrap_or("").to_string();
                            let mut live2 = ui::Live::new();
                            let started2 = Instant::now();
                            let mut cb2 = |d: u64, t: u64| {
                                if ui::is_tty() {
                                    live2.update(&ui::progress_line(d, t, started2), false);
                                }
                            };
                            let retry = download::download_audio(
                                ncm,
                                &retry_url,
                                &audio_base,
                                retry_ms,
                                Some(retry_br),
                                &mut cb2,
                            )
                            .await;
                            live2.finish();
                            source = format!("{source}→官方");
                            match retry {
                                Ok((p, _)) => p,
                                Err(e2) => {
                                    result.error = Some(format!("{why}; 降级重试失败: {e2}"));
                                    return result;
                                }
                            }
                        }
                        _ => {
                            result.error = Some(why);
                            return result;
                        }
                    }
                } else {
                    result.error = Some(why);
                    return result;
                }
            }
        };

        result.bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        result.audio = Some(path.display().to_string());
        result.source = source.clone();
    }

    // 歌词与封面互不依赖：并发取（原先串行各 1-2 RTT）；先快照 result 只读字段，
    // 两任务各自返回，join 后统一写回（避免同时 &mut result 的借用冲突）
    let audio_path = result.audio.clone();
    let err_was_none = result.error.is_none();
    let source_dash = result.source == "—";
    let lyric_fut = async {
        let mut embed: Option<String> = None;
        let mut lrc_count = 0usize;
        let mut lrc_err: Option<String> = None;
        let mut empty_err = false;
        let mut source_fix = false;
        if !lrc_kinds.is_empty() {
            let spin = ui::Spinner::start(format!("歌词 · {} 类型", lrc_kinds.len()));
            let got = match lrc::fetch_lrcs(ncm, track.id, lrc_kinds).await {
                Ok(g) => {
                    spin.stop();
                    g
                }
                Err(e) => {
                    spin.stop();
                    ui::info(&format!("歌词获取失败（不影响音频）: {e:#}"));
                    lrc_err = Some(format!("{e:#}"));
                    std::collections::HashMap::new()
                }
            };
            let base = match &audio_path {
                Some(p) => PathBuf::from(p).with_file_name(sanitize(&name)),
                None => output.join(sanitize(&name)),
            };
            let dirs: Vec<PathBuf> = if lrc_dirs.is_empty() {
                vec![base
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| output.to_path_buf())]
            } else {
                lrc_dirs.to_vec()
            };
            let written = lrc::write_lrcs(&got, &base, &dirs);
            lrc_count = written.len();
            embed = lrc::pick_embed(&got);
            if got.is_empty() && audio_path.is_none() && err_was_none {
                empty_err = true;
            }
            if source_dash {
                source_fix = true;
            }
        }
        (embed, lrc_count, lrc_err, empty_err, source_fix)
    };
    // 封面（仅音频存在时；下载失败不阻塞）
    let cover_fut = async {
        audio_path.as_ref()?;
        // 搜索接口返回的 json 不带 picUrl，先取本地三处，缺失则二跳 song/detail 补全
        let mut pic = pick_pic_url(song).map(str::to_owned);
        if pic.is_none() {
            let detail = ncm.song_detail(&[track.id]).await.ok();
            pic = detail
                .as_ref()
                .and_then(|v| v.first())
                .and_then(pick_pic_url)
                .map(str::to_owned);
        }
        match pic {
            Some(url) => {
                // 放宽（TODO #22 用户：总是报封面失败但实际可写）：尝试序列 =
                // 原样 → http 换 https（部分网络拒明文）→ 等 500ms 再原样（瞬时网络抖动）
                let https_url = url.replace("http://", "https://");
                let mut tries: Vec<String> = vec![url.clone()];
                if https_url != url {
                    tries.push(https_url);
                }
                tries.push(url);
                let mut last_err: Option<anyhow::Error> = None;
                for (i, u) in tries.into_iter().enumerate() {
                    if i > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    }
                    match ncm.fetch_bytes(&u, 8 * 1024 * 1024).await {
                        Ok(bytes) => return Some(bytes),
                        Err(e) => last_err = Some(e),
                    }
                }
                ui::info(&format!(
                    "封面下载失败（不影响文件）: {}",
                    last_err.map(|e| e.to_string()).unwrap_or_default()
                ));
                None
            }
            None => {
                ui::info("该曲无封面信息，跳过嵌入");
                None
            }
        }
    };
    let ((embed_lyrics, lrc_count, lrc_err, empty_err, source_fix), embed_cover) =
        tokio::join!(lyric_fut, cover_fut);
    result.lrc = lrc_count;
    if let Some(e) = lrc_err {
        result.lrc_err = Some(e);
    }
    if empty_err {
        result.error = Some("无可用歌词".into());
    }
    if source_fix {
        result.source = source;
    }

    // 标签统一在歌词/封面就绪后写入；瞬时失败（句柄/占用）隔 200ms 重试一次
    //（TODO #22 用户：报写入失败但实际可写）
    if let Some(p) = &result.audio {
        let path = std::path::Path::new(p);
        let attempt = || {
            tags::write_tags(
                path,
                &track.title,
                &track.artists,
                &track.album,
                embed_lyrics.as_deref(),
                embed_cover.as_deref(),
                Some(track.id),
            )
        };
        let mut res = attempt();
        if res.is_err() {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            res = attempt();
        }
        if let Err(e) = res {
            ui::info(&format!("标签写入失败（不影响文件）: {e}"));
        }
    }

    result
}

/// 探测播放器：--player → $NCM_PLAYER → mpv → ffplay；返回 (程序, 额外参数)
fn find_player(spec: Option<&str>) -> Option<(String, Vec<String>)> {
    // 显式指定（--player / $NCM_PLAYER）：直接按空白切分使用
    if let Some(s) = spec {
        let mut it = s.split_whitespace().map(String::from);
        let prog = it.next()?;
        return Some((prog, it.collect()));
    }
    if let Ok(v) = std::env::var("NCM_PLAYER") {
        let v = v.trim();
        if !v.is_empty() {
            let mut it = v.split_whitespace().map(String::from);
            let prog = it.next()?;
            return Some((prog, it.collect()));
        }
    }
    // 候选程序需真实存在（带 --version 探测）
    let candidates: [(&str, &[&str]); 2] = [
        ("mpv", &["--no-video"]),
        ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "error"]),
    ];
    for (prog, args) in candidates {
        let ok = std::process::Command::new(prog)
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok();
        if ok {
            return Some((
                prog.to_string(),
                args.iter().map(|s| s.to_string()).collect(),
            ));
        }
    }
    None
}

/// 旧目标别名迁移提示：daily/today/roam 现为 --daily/--roam 标志，
/// 字面命中时本次按关键词搜索，提示避免静默换义后用户困惑（json/quiet 下自动静默）
fn hint_legacy_alias(targets: &[String], is_play: bool) {
    if targets
        .iter()
        .any(|t| matches!(t.as_str(), "daily" | "today"))
    {
        ui::info("daily/today 已移除目标别名，每日推荐请用 --daily（本次按关键词搜索）");
    }
    if is_play && targets.iter().any(|t| t == "roam") {
        ui::info("roam 已移除目标别名，私人漫游请用 --roam（本次按关键词搜索）");
    }
}

/// download 的批量编排：收集曲目（--daily / ID / 链接 / 关键词）→ TTY 交互选号 → 下载
///
/// 关键词取 `-n` 候选；非 TTY 且未给 `-d` 时取最相关 1 首（兼容旧用法），
/// TTY 下列出候选表并交互选择（回车仅展示不下载）。
async fn run_batch(
    ncm: &Ncm,
    targets: Vec<String>,
    opts: DownloadArgs,
    daily: bool,
) -> Result<i32> {
    let mut songs: Vec<Value> = Vec::new();
    let mut scope: Vec<String> = Vec::new();
    let mut opts = opts;
    if opts.quality.is_none() {
        opts.quality = Some(config::default_quality());
    }
    // -j 未指定回退 config download.jobs（单次显式指定优先）
    if opts.jobs.is_none() {
        opts.jobs = Some(config::download_jobs());
    }
    let tty = !opts.json && std::io::IsTerminal::is_terminal(&std::io::stdin());
    let interactive = tty && opts.download.is_none();
    // 行内刷新：单任务批量下载时 step/进度原地覆盖，只固化结果行（离开 run_batch 恢复）
    ui::set_live(tty && opts.jobs.unwrap_or(1) == 1 && !opts.dry_run);
    struct LiveGuard;
    impl Drop for LiveGuard {
        fn drop(&mut self) {
            ui::set_live(false);
        }
    }
    let _live_guard = LiveGuard;

    // --daily：每日推荐置于最前（与其它目标叠加）
    if daily {
        let s = ncm.daily_songs().await?;
        if s.is_empty() {
            bail!("每日推荐为空（该接口需登录：ncm login --session/--cookie）");
        }
        scope.push(format!("每日推荐({})", s.len()));
        songs.extend(s);
    }

    // 多目标逐个解析：单个失败记录并继续（全部失败才整体报错），不再一错全盘放弃
    let mut target_errs: Vec<String> = Vec::new();
    for target in &targets {
        // 显式 match 而非 `?`：单目标失败记录后继续（`?` 会从本函数整体返回，
        // 使下方「单个失败记录并继续」的收集逻辑永远不可达）
        let step: Result<()> = if is_target_like(target) {
            match resolve_target(ncm, target, opts.artist, 0).await {
                Ok((found, desc)) => {
                    scope.push(format!("{desc}({})", found.len()));
                    songs.extend(found);
                    Ok(())
                }
                Err(e) => Err(e),
            }
        } else {
            // 关键词：交互或显式 -d 时保留全部候选，否则只取最相关 1 首
            let n = if interactive || opts.download.is_some() {
                opts.limit
            } else {
                1
            };
            if !opts.json {
                ui::step(&format!("搜索 “{target}”"));
            }
            match ncm.search(target, n).await {
                Ok(found) if !found.is_empty() => {
                    scope.push(format!("搜索 “{target}”({})", found.len()));
                    songs.extend(found);
                    Ok(())
                }
                Ok(_) => Err(anyhow::anyhow!("未搜索到结果: {target}")),
                Err(e) => Err(e),
            }
        };
        if let Err(e) = step {
            target_errs.push(format!("{target}: {e:#}"));
        }
    }
    for e in &target_errs {
        ui::fail(&format!("目标解析失败 · {e}"));
    }

    // 按曲 id 保序去重：同一首出现在多个目标（歌单交叠/重复输入）时只下一份
    let mut seen_ids = std::collections::HashSet::new();
    songs.retain(|s| s["id"].as_u64().is_none_or(|id| seen_ids.insert(id)));

    if songs.is_empty() {
        if scope.is_empty() && !target_errs.is_empty() {
            bail!("全部目标解析失败: {}", target_errs.join("；"));
        }
        if scope.is_empty() {
            bail!("没有可下载的曲目");
        }
        bail!("没有可下载的曲目: {}", scope.join(" / "));
    }

    // 已给 -d 直接选择；否则 TTY 交互询问（回车仅展示）
    let mut sel = opts.download.clone();
    if sel.is_none() && tty {
        print_search_table(&songs);
        ui::info("下载指定项: -d 1,3 / 5-8 / all");
        use std::io::Write;
        eprint!("输入要下载的编号 (如 1,3,5-8/all，回车仅列出): ");
        std::io::stderr().flush().ok();
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line)? > 0 {
            let t = line.trim().to_string();
            if !t.is_empty() {
                sel = Some(t);
            }
        }
        match sel {
            Some(s) => {
                let picked = pick_items(&songs, &s)?;
                scope.push(format!("选择 {s}({}/{})", picked.len(), songs.len()));
                songs = picked;
            }
            None => return Ok(0), // 仅展示，不下载
        }
    } else if let Some(s) = &sel {
        let picked = pick_items(&songs, s)?;
        scope.push(format!("选择 {s}({}/{})", picked.len(), songs.len()));
        songs = picked;
    }

    // 多条目下载前给预估并 y/N 确认；-y/--yes 或 config download.confirm=false 跳过（非交互/预演直接放行）
    if songs.len() > 1
        && tty
        && !opts.quiet
        && !opts.yes
        && !opts.dry_run
        && config::download_confirm()
    {
        let total_ms: u64 = songs.iter().map(|s| Track::from_json(s).duration_ms).sum();
        let br = quality_est_br(opts.quality.as_deref().unwrap_or("lossless"));
        let est = (total_ms as f64 / 1000.0) * br as f64 / 8.0;
        ui::info(&format!(
            "将下载 {} 首 · 总时长 {} · 音质 {} · 预估大小 {}",
            songs.len(),
            hms(total_ms),
            opts.quality.as_deref().unwrap_or("lossless"),
            ui::human_size(est as u64)
        ));
        if !ui::confirm("确认下载？", true) {
            ui::info("已取消下载");
            return Ok(0);
        }
    }

    download_songs(ncm, songs, scope, opts)
        .await
        .map(|(code, _)| code)
}

/// 下载已收集的曲目：校验选项 → 逐首处理 → 汇总报告
/// 返回 (退出码, 每首结果——供 --save 播放取本地路径)
async fn download_songs(
    ncm: &Ncm,
    songs: Vec<Value>,
    scope: Vec<String>,
    opts: DownloadArgs,
) -> Result<(i32, Vec<ItemResult>)> {
    if opts.only_lrc && opts.no_lrc {
        bail!("--only-lrc 与 --no-lrc 互斥，只能指定其一");
    }
    if opts.dry_run && opts.json {
        bail!("--dry-run 与 --json 互斥");
    }
    // -j 未指定回退 config download.jobs（快捷下载等直调路径也统一生效）
    let jobs = opts.jobs.unwrap_or_else(config::download_jobs);
    if songs.is_empty() {
        ui::fail("没有可处理的曲目");
        return Ok((1, Vec::new()));
    }
    let started = Instant::now();
    let lrc_kinds: Vec<&'static str> = if opts.no_lrc {
        Vec::new()
    } else {
        lrc::parse_lrc_selection(&opts.lrcs)?
    };
    let quality = normalize_quality(opts.quality.as_deref().unwrap_or("lossless")).to_string();
    let _ = quality_br(opts.quality.as_deref().unwrap_or("lossless"))?;

    let out_arg = opts
        .output
        .clone()
        .or_else(config::download_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    let output = out_arg.canonicalize().unwrap_or_else(|_| {
        std::fs::create_dir_all(&out_arg).ok();
        std::fs::canonicalize(&out_arg).unwrap_or_else(|_| out_arg.clone())
    });
    let lrc_dirs: Vec<PathBuf> = opts
        .lrc_dir
        .iter()
        .map(|p| {
            std::fs::create_dir_all(p).ok();
            std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())
        })
        .collect();

    if !opts.only_lrc && !opts.dry_run {
        std::fs::create_dir_all(&output)?;
    }

    if !opts.json {
        ui::step(&format!("共 {} 首 · {}", songs.len(), scope.join(" + ")));
    }

    let mut items: Vec<ItemResult> = Vec::new();
    let total = songs.len();
    let json_flag = opts.json;
    // 结果行打印（两分支共用）：按完成顺序输出，编号取自原下标
    let show = |idx: usize, r: &ItemResult| {
        ui::live_clear();
        ui::shared_file_done(); // C6b：推进共享进度行首数（未激活为 no-op）
        if json_flag {
            // JSON 模式逐条静默，最后统一输出
        } else if opts.dry_run {
            // dry-run 行已在 download_one 打印
        } else if let Some(s) = &r.skipped {
            ui::skip(&format!(
                "{}/{} {} · {s}",
                idx + 1,
                total,
                truncate(&r.title)
            ));
        } else if let Some(e) = &r.error {
            ui::fail(&format!(
                "{}/{} {} · {}",
                idx + 1,
                total,
                truncate(&r.title),
                ui::truncate_width(e, 64)
            ));
        } else {
            let mut parts: Vec<String> = Vec::new();
            if let Some(p) = &r.audio {
                let file = std::path::Path::new(p)
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                parts.push(format!(
                    "{file} · {} · {}",
                    ui::human_size(r.bytes),
                    r.source
                ));
            }
            if r.lrc > 0 {
                parts.push(format!("歌词×{}", r.lrc));
            }
            ui::ok(&format!(
                "{}/{} {} · {}",
                idx + 1,
                total,
                truncate(&r.title),
                parts.join(" · ")
            ));
        }
    };

    if jobs > 1 {
        // 并发分支：--jobs N 限流，结果行按完成顺序即时输出，最后按原下标排序出报告
        // 注：future 在 for 循环里直接构造（闭包写法会触发 spawn 的 HRTB 泛型提升失败）
        use futures_util::StreamExt;
        ui::set_concurrent(true);
        if !opts.dry_run {
            ui::shared_begin(total); // C6b：聚合各任务字节进度，单行刷新
        }
        // 预绑定引用：async move 块内直接用会逐次 move 外层拥有的值
        let opts_r = &opts;
        let lrc_kinds_r = &lrc_kinds;
        let quality_r = &quality;
        let output_r = &output;
        let lrc_dirs_r = &lrc_dirs;
        let mut futs = Vec::with_capacity(songs.len());
        for (i, song) in songs.iter().enumerate() {
            let fut = async move {
                let r = download_one(
                    ncm,
                    song,
                    opts_r,
                    lrc_kinds_r,
                    quality_r,
                    output_r,
                    lrc_dirs_r,
                    i + 1,
                    total,
                )
                .await;
                (i, r)
            };
            futs.push(fut);
        }
        let mut paired: Vec<(usize, ItemResult)> = Vec::new();
        let mut stream = futures_util::stream::iter(futs).buffer_unordered(jobs as usize);
        while let Some((i, r)) = stream.next().await {
            show(i, &r);
            paired.push((i, r));
        }
        ui::shared_end();
        ui::set_concurrent(false);
        paired.sort_by_key(|(i, _)| *i);
        items = paired.into_iter().map(|(_, r)| r).collect();
    } else {
        for (i, song) in songs.iter().enumerate() {
            let r = download_one(
                ncm,
                song,
                &opts,
                &lrc_kinds,
                &quality,
                &output,
                &lrc_dirs,
                i + 1,
                total,
            )
            .await;
            show(i, &r);
            items.push(r);
        }
    }

    if let Some(m3u) = &opts.m3u {
        write_m3u(m3u, &items)?;
    }

    let code = report(&items, &opts, &output, started.elapsed())?;
    Ok((code, items))
}

/// 导出 M3U 播放列表：仅成功下载的曲目，路径相对播放列表所在目录（无法相对时用绝对路径）
fn write_m3u(path: &std::path::Path, items: &[ItemResult]) -> Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    let base = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let mut out = String::from("#EXTM3U\n");
    let mut n = 0usize;
    for it in items.iter().filter(|i| i.audio.is_some()) {
        let audio = std::path::Path::new(it.audio.as_deref().unwrap_or(""));
        let rel = audio.strip_prefix(&base).unwrap_or(audio);
        out.push_str(&format!(
            "#EXTINF:{},{title} - {artists}\n{file}\n",
            (it.duration_ms / 1000).min(i64::MAX as u64),
            title = it.title,
            artists = it.artists,
            file = rel.display(),
        ));
        n += 1;
    }
    let mut f = std::fs::File::create(path)?;
    f.write_all(out.as_bytes())?;
    ui::ok(&format!("M3U 导出 {n} 首 → {}", path.display()));
    Ok(())
}

fn truncate(s: &str) -> String {
    ui::truncate_width(s, 30)
}

/// Unix 秒 → "YYYY-MM-DD"（Howard Hinnant 民用历算法，无 chrono 依赖）
fn fmt_unix_date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn print_search_table(songs: &[Value]) {
    let rows: Vec<Vec<String>> = songs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let album = s["album"]["name"]
                .as_str()
                .or_else(|| s["al"]["name"].as_str())
                .unwrap_or("");
            let dur = s["duration"]
                .as_u64()
                .or_else(|| s["dt"].as_u64())
                .unwrap_or(0);
            let name = s["name"].as_str().unwrap_or("");
            let id = s["id"].as_u64().unwrap_or(0);
            vec![
                (i + 1).to_string(),
                ui::accent(name),
                first_artist(s),
                album.to_string(),
                ui::dim(&hms(dur)),
                ui::dim(&id.to_string()),
            ]
        })
        .collect();
    ui::table(&["#", "歌名", "歌手", "专辑", "时长", "ID"], &rows);
}

/// 多类型统一表：通用列 + 类型列（单组 type=1 仍走 print_search_table 保持原状）
fn print_render_table(rows: &[searchtype::RenderRow]) {
    let body: Vec<Vec<String>> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            vec![
                (i + 1).to_string(),
                r.name.clone(),
                r.artist.clone(),
                r.meta.clone(),
                r.label.to_string(),
                r.id.clone(),
            ]
        })
        .collect();
    ui::table(
        &["#", "名称", "艺术家·创建者", "时长·曲数", "类型", "ID"],
        &body,
    );
}

fn print_search_json(songs: &[Value]) -> Result<()> {
    let arr: Vec<Value> = songs
        .iter()
        .map(|s| {
            json!({
                "id": s["id"],
                "name": s["name"],
                "artists": s["artists"].as_array().or_else(|| s["ar"].as_array())
                    .map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>()),
                "album": s["album"]["name"].as_str().or_else(|| s["al"]["name"].as_str()),
                "duration_ms": s["duration"].as_u64().or_else(|| s["dt"].as_u64()),
            })
        })
        .collect();
    println!("{}", serde_json::to_string_pretty(&Value::Array(arr))?);
    Ok(())
}

/// 是否像 ID/链接目标（纯数字 / list.123 形式 / URL），否则按关键词处理
fn is_target_like(t: &str) -> bool {
    let t = t.trim();
    t.chars().all(|c| c.is_ascii_digit()) && !t.is_empty()
        || t.starts_with("http")
        || t.split_once('.').is_some_and(|(k, v)| {
            matches!(k, "list" | "song" | "album" | "artist")
                && v.chars().all(|c| c.is_ascii_digit())
        })
}

/// 选择器解析：`all` / 单号 `3` / 列表 `1,3` / 范围 `5-8`、`1-`（到末尾）、`-3`（开头到 3）
/// 修饰（m1177）：整串提取全部 `[...]` 组先于 token 切分（括号内可含空格/逗号），
/// 作用于整个选择结果，如 `all[search:live]`、`1,3[dur:1h]`
fn pick_items(items: &[Value], selector: &str) -> Result<Vec<Value>> {
    let (sel, mods) = model::extract_mods(selector).map_err(|e| anyhow::anyhow!(e))?;
    let sel = sel.trim();
    let mut picked = if sel.eq_ignore_ascii_case("all") || (sel.is_empty() && !mods.is_empty()) {
        items.to_vec()
    } else {
        let n = items.len();
        let mut picked = Vec::new();
        // 已选曲 id 集合：重复编号/范围重叠去重 O(1)（原先每次线性扫 picked = O(k²)）
        let mut seen: std::collections::HashSet<u64> = std::collections::HashSet::new();
        for token in sel.split([',', ' ']) {
            let t = token.trim();
            if t.is_empty() {
                continue;
            }
            let (lo, hi) = match t.split_once('-') {
                // 范围：`5-8` / `1-`（到末尾）/ `-3`（开头到 3）
                Some((a, b)) => {
                    let lo = if a.is_empty() {
                        1
                    } else {
                        a.parse::<usize>()
                            .map_err(|_| anyhow::anyhow!("无效编号: {a}"))?
                    };
                    let hi = if b.is_empty() {
                        n
                    } else {
                        b.parse::<usize>()
                            .map_err(|_| anyhow::anyhow!("无效编号: {b}"))?
                    };
                    (lo, hi)
                }
                None => {
                    let v = t
                        .parse::<usize>()
                        .map_err(|_| anyhow::anyhow!("无效编号: {t}"))?;
                    (v, v)
                }
            };
            if lo < 1 || hi > n || lo > hi {
                bail!("选择超出范围: {t}（共 {n} 条）");
            }
            for idx in lo..=hi {
                let item = &items[idx - 1];
                // 无 id 的项无法进集合：保守每次都收（不误删）
                if item["id"].as_u64().is_none_or(|id| seen.insert(id)) {
                    picked.push(item.clone());
                }
            }
        }
        if picked.is_empty() {
            bail!("未选择任何结果");
        }
        picked
    };
    // 修饰过滤（m1177）：search/dur 依次应用；滤空给专属报错
    if !mods.is_empty() {
        let n = picked.len();
        let idx = model::mod_reduce((1..=n).collect(), &picked, &mods);
        if idx.len() != n {
            picked = idx.into_iter().map(|i| picked[i - 1].clone()).collect();
        }
        if picked.is_empty() {
            bail!("修饰后无匹配结果");
        }
    }
    Ok(picked)
}

fn report(
    items: &[ItemResult],
    opts: &DownloadArgs,
    output: &std::path::Path,
    elapsed: std::time::Duration,
) -> Result<i32> {
    let audio = items.iter().filter(|i| i.audio.is_some()).count();
    let lrc: usize = items.iter().map(|i| i.lrc).sum();
    let bytes: u64 = items.iter().map(|i| i.bytes).sum();
    let skipped: Vec<String> = items
        .iter()
        .filter_map(|i| i.skipped.as_ref().map(|s| format!("{}（{s}）", i.title)))
        .collect();
    let failed: Vec<String> = items
        .iter()
        .filter(|i| i.error.is_some() && i.audio.is_none())
        .map(|i| format!("{}（{}）", i.title, i.error.clone().unwrap_or_default()))
        .collect();

    if opts.json {
        let json_items: Vec<Value> = items
            .iter()
            .map(|i| {
                json!({
                    "title": i.title,
                    "artists": i.artists,
                    "audio": i.audio,
                    "lrc": i.lrc,
                    "bytes": i.bytes,
                    "source": i.source,
                    "skipped": i.skipped,
                    "error": i.error,
                    "lrc_error": i.lrc_err,
                })
            })
            .collect();
        let out = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "output": output.display().to_string(),
            "quality": opts.quality.as_deref().unwrap_or("lossless"),
            "dry_run": opts.dry_run,
            "elapsed_secs": elapsed.as_secs(),
            "items": json_items,
            "summary": {"audio": audio, "lrc": lrc, "bytes": bytes,
                        "skipped": skipped, "failed": failed},
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(if failed.is_empty() { 0 } else { 1 });
    }

    // 播放期（sink 已装）：空行/表格挪共享光标会打乱 overlay 块，跳过；
    // 收据行走 sink 进常驻第三行（结果在哪，TUI 四问）
    if !ui::sink_active() {
        println!();
    }
    // 结果一览表（dry-run 已有逐首 [dry-run] 行，不重复）
    if !opts.dry_run && !items.is_empty() && !ui::sink_active() {
        let rows: Vec<Vec<String>> = items
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let icon = if r.error.is_some() && r.audio.is_none() {
                    ui::bad("×")
                } else if r.skipped.is_some() {
                    ui::warn("◌")
                } else {
                    ui::good("✓")
                };
                let note = if let Some(e) = &r.error {
                    ui::truncate_width(e, 30)
                } else if let Some(e) = &r.lrc_err {
                    ui::warn(&format!("歌词失败: {}", ui::truncate_width(e, 20)))
                } else if let Some(s) = &r.skipped {
                    s.clone()
                } else if r.lrc > 0 {
                    format!("歌词×{}", r.lrc)
                } else {
                    String::new()
                };
                vec![
                    (i + 1).to_string(),
                    icon,
                    ui::truncate_width(&format!("{} - {}", r.title, r.artists), 40),
                    r.source.clone(),
                    if r.bytes > 0 {
                        ui::human_size(r.bytes)
                    } else {
                        "—".into()
                    },
                    note,
                ]
            })
            .collect();
        ui::table(&["#", "状态", "曲目", "来源", "大小", "备注"], &rows);
    }

    let mut parts: Vec<String> = Vec::new();
    if opts.dry_run {
        parts.push(format!("dry-run 预演 {} 项 · 未写入文件", items.len()));
    } else if opts.only_lrc {
        parts.push(format!("歌词文件 {lrc}"));
    } else {
        parts.push(format!("音频 {audio}"));
        if lrc > 0 {
            parts.push(format!("歌词 {lrc} 份"));
        }
        if bytes > 0 {
            parts.push(ui::human_size(bytes).to_string());
        }
    }
    let secs = elapsed.as_secs();
    let dur_str = if secs >= 60 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    };
    parts.push(format!("耗时 {dur_str}"));
    if !opts.dry_run {
        // 收据带存储目录：大批量下载后可直接定位落盘位置（dry-run 未写入不显示）
        parts.push(format!("→ {}", output.display()));
    }
    let done = if opts.only_lrc { lrc } else { audio };
    // 汇总行要固化留屏：先清动态行再退出行内刷新模式
    ui::live_clear();
    ui::set_live(false);
    ui::step(&format!("完成 {done} · {}", parts.join(" · ")));
    log::info("dl", &format!("完成 {done} · {}", parts.join(" · ")));
    if !skipped.is_empty() {
        // 大批量测试定位用：跳过名单全量入日志（截断前 50 防爆行）
        log::warn(
            "dl",
            &format!(
                "跳过 {} 首：{:?}{}",
                skipped.len(),
                &skipped[..skipped.len().min(50)],
                if skipped.len() > 50 {
                    " …(截断)"
                } else {
                    ""
                }
            ),
        );
        if opts.dry_run {
            ui::info(&format!(
                "跳过 {}: {}",
                skipped.len(),
                skipped
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("；")
            ));
        } else {
            ui::skip(&format!("跳过 {} 首", skipped.len()));
        }
    }
    if !failed.is_empty() {
        // 失败名单进 ERROR 级（滚动区上表会滚走，日志才是可回查的全量证据）
        log::error(
            "dl",
            &format!(
                "失败 {} 首：{:?}{}",
                failed.len(),
                &failed[..failed.len().min(50)],
                if failed.len() > 50 {
                    " …(截断)"
                } else {
                    ""
                }
            ),
        );
        if opts.dry_run {
            ui::fail(&format!(
                "失败 {}: {}",
                failed.len(),
                failed
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("；")
            ));
        } else {
            ui::fail(&format!("失败 {} 首（详情见上表）", failed.len()));
        }
    }
    Ok(if failed.is_empty() { 0 } else { 1 })
}

/// 并发检测已存各 profile 的 VIP，返回第一个 VIP 的 profile 名；全非 VIP/仅 default → None
async fn detect_vip_profile() -> Option<String> {
    let profiles = session::list_profiles();
    if profiles.len() <= 1 {
        return None;
    }
    let checks: Vec<_> = profiles
        .iter()
        .map(|p| {
            let p = p.clone();
            async move {
                let cookie = session::load_profile(Some(&p))?;
                let ncm = api::Ncm::with_cookie(Some(&cookie)).ok()?;
                let vip = ncm.vip_status().await.unwrap_or(false);
                vip.then_some(p)
            }
        })
        .collect();
    let found = futures_util::future::join_all(checks).await;
    let hit = found.into_iter().flatten().next()?;
    ui::kv("VIP", &format!("profile `{hit}` 自动选用"));
    Some(hit)
}

#[tokio::main]
async fn main() {
    // 手写 help 渲染先于 clap：裸调用 / --help / help / <cmd> --help
    if help::try_help_intercept() {
        return;
    }
    // 解析失败走项目风格报错（短名形态 + err 前缀 + 不教 help，TODO 109）
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => help::report_parse_error(&e),
    };
    if cli.verbose {
        log::set_console(true); // -v：日志 stderr 镜像 + 打印日志产出位置
    }
    log::init(); // 运行日志尽早打开：后续所有 toast/对账/IPC 事件都入 ncm.run.log
                 // panic 落日志（m1217 退出审计 S6/E13）：无 hook 时 panic 只往终端挤行、
                 // run.log 永远查无对证；先记日志再走默认 hook 打印（raw 模式下打印可能
                 // 被挤行遮住，以日志为准）
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error("panic", &format!("{info}"));
        prev_hook(info);
    }));
    let code = match run(cli).await {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("{e:#}");
            log::error("main", &msg); // 顶层失败也留痕（ui::fail 只进滚动区）
            ui::fail(&msg);
            1
        }
    };
    std::process::exit(code);
}

/// 命令 → 板块名（决定用哪个 profile 凭据：`ncm config set profile.<板块> <名>`）
fn section_of(cmd: Option<&Commands>) -> &'static str {
    match cmd {
        Some(Commands::Search { .. }) => "search",
        Some(Commands::Download { .. }) => "download",
        Some(Commands::Info { .. }) | Some(Commands::Playlist { .. }) => "list",
        Some(Commands::Recommend { .. }) => "recommend",
        Some(Commands::Play { daily, roam, .. }) => {
            // 板块优先级与目标一致：漫游 > 每日推荐 > 普通播放
            if *roam {
                "roam"
            } else if *daily {
                "recommend"
            } else {
                "play"
            }
        }
        _ => "default",
    }
}

/// 歌单目标解析：名称或 ID → (id, name)；target 为 None 时取"我喜欢的音乐"
fn resolve_playlist(lists: &[Value], target: Option<&str>) -> Result<(u64, String)> {
    let Some(t) = target else {
        // 默认红心歌单（subscribed=false 且名称匹配）
        for p in lists {
            if p["name"].as_str() == Some("我喜欢的音乐") {
                return Ok((p["id"].as_u64().unwrap_or(0), "我喜欢的音乐".to_string()));
            }
        }
        // 兜底：第一个自己创建的歌单
        for p in lists {
            if p["subscribed"].as_bool() == Some(false) {
                let name = p["name"].as_str().unwrap_or("").to_string();
                return Ok((p["id"].as_u64().unwrap_or(0), name));
            }
        }
        anyhow::bail!("未找到歌单，请用 -p 指定");
    };
    // 纯数字 → 按 ID 匹配
    if t.chars().all(|c| c.is_ascii_digit()) && !t.is_empty() {
        let id: u64 = t.parse()?;
        for p in lists {
            if p["id"].as_u64() == Some(id) {
                let name = p["name"].as_str().unwrap_or("").to_string();
                return Ok((id, name));
            }
        }
        return Ok((id, t.to_string())); // 不在列表也允许（收藏的歌单等）
    }
    // 名称匹配（精确优先，再前缀）
    for p in lists {
        if p["name"].as_str() == Some(t) {
            let name = p["name"].as_str().unwrap_or("").to_string();
            return Ok((p["id"].as_u64().unwrap_or(0), name));
        }
    }
    for p in lists {
        if let Some(n) = p["name"].as_str() {
            if n.starts_with(t) {
                return Ok((p["id"].as_u64().unwrap_or(0), n.to_string()));
            }
        }
    }
    anyhow::bail!("未找到歌单「{t}」，可用 ncm pl list 查看")
}

/// like 目标链接必须是歌曲链接：专辑/歌单/歌手链接的 id 段是别的实体的 ID，
/// 误加会把毫不相干的歌收藏进红心，入口拦截
fn require_song_url(s: &str) -> Result<()> {
    let t = s.trim();
    if t.starts_with("http") && !t.contains("/song") {
        anyhow::bail!(
            "「{s}」不是歌曲链接（专辑/歌单/歌手的 ID 不能直接喜欢，请用歌曲链接或歌曲 ID）"
        );
    }
    Ok(())
}

/// 歌曲 ID / 链接 → u64（纯数字或 URL 尾段）
fn parse_id_or_url(s: &str) -> Result<u64> {
    let s = s.trim();
    if s.chars().all(|c| c.is_ascii_digit()) && !s.is_empty() {
        return s.parse().map_err(|_| anyhow::anyhow!("无效 ID: {s}"));
    }
    if s.starts_with("http") {
        if let Some(pos) = s.find("?id=") {
            let id = &s[pos + 4..];
            let id = id.split(['&', '#']).next().unwrap_or("");
            if !id.is_empty() {
                return id
                    .parse()
                    .map_err(|_| anyhow::anyhow!("无法从链接解析 ID: {s}"));
            }
        }
        let path = s.split('?').next().unwrap_or("");
        let tail = path.trim_end_matches('/');
        if let Some((_, last)) = tail.rsplit_once('/') {
            if !last.is_empty() && last.chars().all(|c| c.is_ascii_digit()) {
                return last
                    .parse()
                    .map_err(|_| anyhow::anyhow!("无法从链接解析 ID: {s}"));
            }
        }
    }
    anyhow::bail!("无法识别的歌曲目标: {s}")
}

/// `ncm login`：显式凭据解析并保存，或用已保存凭据检查状态（不依赖全局凭据解析，
/// 避免 profile 绑定失效/NCM_COOKIE 非法时无法自举修复）
async fn run_login(cli: Cli) -> Result<i32> {
    let Commands::Login {
        session,
        cookie,
        logout,
        profile,
    } = cli.cmd.expect("run_login 仅处理 Login")
    else {
        unreachable!("run_login 仅处理 Login");
    };
    let prof = profile.as_deref();
    if logout {
        let had = session::clear_profile(prof)?;
        let name = prof.unwrap_or("默认");
        if had {
            ui::ok(&format!("已删除 {name} profile 的登录凭据"));
        } else {
            ui::info(&format!("{name} profile 没有已保存的凭据"));
        }
        return Ok(0);
    }
    // 显式输入 → 解析并保存；无输入 → 用已保存凭据检查状态
    let given = session.is_some() || cookie.is_some();
    let auth_str = if let Some(p) = &session {
        let raw =
            std::fs::read(p).with_context(|| format!("读取 session 文件失败: {}", p.display()))?;
        session::parse_session(&raw)
            .with_context(|| format!("解析 session 文件失败: {}", p.display()))?
    } else if let Some(c) = &cookie {
        let c = c.trim();
        if !c.contains('=') {
            bail!("cookie 格式应为 \"MUSIC_U=xxx; __csrf=yyy\"");
        }
        c.to_string()
    } else if let Some(saved) = session::load_profile(prof) {
        saved
    } else {
        ui::info(&format!(
            "未保存凭据。用法:\n  ncm login --session <pyncm文件>\n  ncm login --cookie \"MUSIC_U=...; __csrf=...\"\n  ncm login --profile <档名|uid|用户名>  保存/查看指定 profile（多账号，档名/uid/用户名均可选中）\n  ncm login --logout [--profile <名称>]  登出\n凭据连同 uid/用户名一并保存到 {}",
            session::sessions_path().display()
        ));
        return Ok(0);
    };
    let ncm = Ncm::with_cookie(Some(&auth_str))?;
    let _sp = ui::Spinner::start("检查登录状态…");
    match ncm.whoami().await? {
        Some((uid, name)) => {
            if given {
                // whoami 元数据（uid/用户名）一并入库：之后 --profile 可按二者反查
                let path = session::save_profile(prof, &auth_str, Some(uid), Some(&name))?;
                ui::ok(&format!(
                    "登录成功并已保存：{name} (uid {uid})\n  凭据: {}",
                    path.display()
                ));
            } else {
                // 已保存凭据检查：whoami 元数据一并补全（旧档 uid/name 可能为 null，
                // 补全后 --profile 才能按 uid/用户名反查）
                let path = session::save_profile(prof, &auth_str, Some(uid), Some(&name))?;
                ui::ok(&format!(
                    "已保存凭据有效：{name} (uid {uid})（ncm login --logout 可登出）\n  凭据: {}",
                    path.display()
                ));
            }
            Ok(0)
        }
        None => {
            if given {
                bail!("凭据无效或已过期，未保存");
            }
            bail!("已保存凭据已失效，请重新 ncm login --session/--cookie");
        }
    }
}

/// `ncm config`：读写本地配置文件（不依赖任何远端凭据）
fn run_config(action: &ConfigAction) -> Result<i32> {
    match action {
        ConfigAction::Set { key, value } => {
            config::set(key, value)?;
            ui::ok(&format!("{key} = {value}"));
        }
        ConfigAction::Get { key } => match config::get(key)? {
            Some(v) => println!("{key} = {v}"),
            None => ui::info(&format!("{key} 未配置（ncm config set {key} <值>）")),
        },
        ConfigAction::List => {
            // C16：三列表格——键 / 值（默认或已配置）/ 说明含可选值
            let all = config::list();
            let mut rows: Vec<Vec<String>> = config::all_keys()
                .iter()
                .map(|(k, dv, desc)| {
                    let v = all
                        .iter()
                        .find(|(ek, _)| ek == k)
                        .map(|(_, v)| format!("{v}（已配置）"))
                        .unwrap_or_else(|| format!("{dv}（默认）"));
                    vec![k.to_string(), v, desc.to_string()]
                })
                .collect();
            // 用户手写但不在键表的项（历史/未来键）一并展示，防丢信息
            for (k, v) in &all {
                if !config::all_keys().iter().any(|(ek, _, _)| ek == k) {
                    rows.push(vec![k.clone(), format!("{v}（已配置）"), String::new()]);
                }
            }
            ui::table(&["键", "值", "说明"], &rows);
            ui::info(&format!("配置文件: {}", config::config_path().display()));
        }
        ConfigAction::Unset { key } => {
            if config::unset(key)? {
                ui::ok(&format!("已删除 {key}"));
            } else {
                ui::info(&format!("{key} 未配置"));
            }
        }
    }
    Ok(0)
}

async fn run(cli: Cli) -> Result<i32> {
    ui::set_color(!cli.no_color && std::env::var_os("NO_COLOR").is_none());
    mirror::init(cli.mirror.as_deref());
    // 登录凭据：--session/--cookie 优先，回退 NCM_SESSION/NCM_COOKIE 环境变量，
    // 再 --user 显式指定，再按板块绑的 profile
    let session = cli
        .session
        .clone()
        .or_else(|| std::env::var_os("NCM_SESSION").map(std::path::PathBuf::from));
    let cookie = cli
        .cookie
        .clone()
        .or_else(|| std::env::var("NCM_COOKIE").ok());
    // Login/Logout/Config 是本地文件操作，不依赖任何远端凭据。
    // 必须在全局 resolve_auth_for 之前分流：否则 profile.default 绑定了无凭据的
    // profile、或 NCM_COOKIE 为非法格式时，`ncm login` 会先 bail，无法自举修复。
    if let Some(Commands::Login { .. }) = &cli.cmd {
        return run_login(cli).await;
    }
    if let Some(Commands::Config { action }) = &cli.cmd {
        return run_config(action);
    }
    // download 且未显式指定凭据时，自动检测已存 profile 的 VIP 并优先
    let user = if cli.user.is_some()
        || session.is_some()
        || cookie.is_some()
        || !matches!(cli.cmd, Some(Commands::Download { .. }))
    {
        cli.user.clone()
    } else {
        detect_vip_profile().await
    };
    let auth = session::resolve_auth_for(
        section_of(cli.cmd.as_ref()),
        session.as_deref(),
        cookie.as_deref(),
        user.as_deref(),
    )?;
    match cli.cmd {
        Some(Commands::Search {
            keyword,
            types,
            limit,
            opts,
        }) => {
            ui::set_json(opts.json);
            ui::set_quiet(opts.quiet);
            let kw = keyword.join(" ");
            let _sp = ui::Spinner::start("搜索中…");
            let types = searchtype::dedup_types(types);
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            let qs = searchtype::quotas(limit, types.len());
            // 多 type 并发发（join_all 保序）：原串行 for-await 每 type 一个 RTT
            let futs: Vec<_> = types
                .iter()
                .zip(&qs)
                .map(|(&ty, &q)| {
                    let ncm = ncm.clone();
                    let kw = kw.clone();
                    async move {
                        // 配额 0 = 不限，请求上限 100
                        let mut items = ncm
                            .search_typed(&kw, ty, if q == 0 { 100 } else { q })
                            .await?;
                        // 服务端不遵守 limit 时按配额截断（JSON 与表格分支共用此处）
                        searchtype::truncate_to_quota(&mut items, q);
                        anyhow::Ok((ty, items))
                    }
                })
                .collect();
            let groups: Vec<(u32, Vec<(u32, Value)>)> = futures_util::future::join_all(futs)
                .await
                .into_iter()
                .collect::<anyhow::Result<_>>()?;
            let total: usize = groups.iter().map(|(_, v)| v.len()).sum();
            if opts.json {
                if groups.len() == 1 {
                    let items: Vec<Value> = groups[0].1.iter().map(|(_, v)| v.clone()).collect();
                    print_search_json(&items)?;
                } else {
                    // 多类型：{ "1": [...], "1000": [...] }，键按 type 字符串字典序
                    // （serde_json::Map 默认 BTreeMap，非输入顺序）
                    let mut obj = serde_json::Map::new();
                    for (ty, items) in &groups {
                        obj.insert(
                            ty.to_string(),
                            Value::Array(items.iter().map(|(_, v)| v.clone()).collect()),
                        );
                    }
                    println!("{}", serde_json::to_string_pretty(&Value::Object(obj))?);
                }
            } else if total == 0 {
                ui::info(&format!("未搜索到结果: {kw}"));
            } else if groups.len() == 1 && groups[0].0 == 1 {
                // 单组单曲：保持原输出不变
                let items: Vec<Value> = groups[0].1.iter().map(|(_, v)| v.clone()).collect();
                print_search_table(&items);
                ui::info(&format!("下载: ncm download \"{kw}\" -d 编号"));
            } else {
                let mut rows: Vec<searchtype::RenderRow> = Vec::new();
                for (_ty, items) in &groups {
                    rows.extend(items.iter().map(|(t, v)| searchtype::extract_row(*t, v)));
                }
                print_render_table(&rows);
                ui::info(&format!(
                    "下载: ncm download \"{kw}\" -d 编号  ·  浏览歌单: ncm info playlist <ID>"
                ));
            }
            Ok(0)
        }
        Some(Commands::Download {
            targets,
            daily,
            opts,
        }) => {
            ui::set_json(opts.json);
            ui::set_quiet(opts.quiet);
            if targets.is_empty() && !daily {
                bail!(
                    "请提供歌曲 ID / 歌单·专辑链接 / 关键词，或加 --daily 下每日推荐（ncm help download）"
                );
            }
            hint_legacy_alias(&targets, false);
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            run_batch(&ncm, targets, opts, daily).await
        }
        Some(Commands::Info {
            action:
                InfoAction::Playlist {
                    target,
                    limit,
                    opts,
                }
                | InfoAction::Album {
                    target,
                    limit,
                    opts,
                }
                | InfoAction::Artist {
                    target,
                    limit,
                    opts,
                },
        }) => {
            ui::set_json(opts.json);
            ui::set_quiet(opts.quiet);
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            let (mut songs, desc) = resolve_list(&ncm, &target, limit as usize).await?;
            if limit > 0 {
                songs.truncate(limit as usize);
            }
            if opts.json {
                print_search_json(&songs)?;
            } else if songs.is_empty() {
                ui::info(&format!("{desc} 没有可显示的曲目"));
            } else {
                print_search_table(&songs);
                ui::info(&format!("下载: ncm download \"{target}\" -d 编号"));
            }
            Ok(0)
        }
        Some(Commands::Recommend { types, limit, opts }) => {
            let _sp = ui::Spinner::start("读取首页推荐…");
            ui::set_json(opts.json);
            ui::set_quiet(opts.quiet);
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            // 去重保序
            let mut kinds: Vec<RecKind> = Vec::new();
            for &k in &types {
                if !kinds.contains(&k) {
                    kinds.push(k);
                }
            }
            let qs = searchtype::quotas(limit, kinds.len());
            // 各源取曲目：单曲源 Vec<Value>；榜单是歌单列表单独处理
            let mut song_rows: Vec<searchtype::RenderRow> = Vec::new();
            let mut topo_rows: Vec<searchtype::RenderRow> = Vec::new();
            let mut json_out = serde_json::Map::new();
            let mut errors: Vec<String> = Vec::new();
            for (&k, &q) in kinds.iter().zip(&qs) {
                let cap = if q == 0 { usize::MAX } else { q as usize };
                let key = match k {
                    RecKind::Daily => "daily",
                    RecKind::Toplist => "toplist",
                    RecKind::Fm => "fm",
                    RecKind::Radar => "radar",
                };
                match k {
                    RecKind::Daily => match ncm.daily_songs().await {
                        Ok(mut s) => {
                            if s.len() > cap {
                                s.truncate(cap);
                            }
                            json_out.insert(key.into(), Value::Array(s.clone()));
                            song_rows.extend(s.iter().map(|v| searchtype::extract_row(1, v)));
                        }
                        Err(e) => errors.push(format!("每日推荐失败: {e:#}")),
                    },
                    RecKind::Fm => match ncm
                        .radio_songs(&config::fm_mode(), &config::fm_scene(), config::fm_limit())
                        .await
                    {
                        Ok(mut s) => {
                            if s.len() > cap {
                                s.truncate(cap);
                            }
                            json_out.insert(key.into(), Value::Array(s.clone()));
                            song_rows.extend(s.iter().map(|v| searchtype::extract_row(1, v)));
                        }
                        Err(e) => errors.push(format!("私人FM失败: {e:#}")),
                    },
                    RecKind::Toplist => match ncm.toplist().await {
                        Ok(mut t) => {
                            if t.len() > cap {
                                t.truncate(cap);
                            }
                            json_out.insert(key.into(), Value::Array(t.clone()));
                            topo_rows.extend(t.iter().map(|it| {
                                searchtype::RenderRow {
                                    name: it["name"].as_str().unwrap_or("-").into(),
                                    artist: it["updateFrequency"].as_str().unwrap_or("-").into(),
                                    meta: format!("{} 首", it["trackCount"].as_u64().unwrap_or(0)),
                                    id: it["id"]
                                        .as_u64()
                                        .map(|x| x.to_string())
                                        .unwrap_or_else(|| "-".into()),
                                    label: "榜单",
                                }
                            }));
                        }
                        Err(e) => errors.push(format!("榜单获取失败: {e:#}")),
                    },
                    RecKind::Radar => {
                        // 每日推荐歌单中筛「私人雷达」；接口失败或未命中给统一兜底
                        let found = ncm.daily_playlists().await.ok().and_then(|pls| {
                            pls.iter()
                                .find(|p| {
                                    p["name"].as_str().is_some_and(|n| n.contains("私人雷达"))
                                })
                                .and_then(|p| p["id"].as_u64())
                        });
                        match found {
                            Some(id) => match resolve_list(&ncm, &id.to_string(), cap).await {
                                Ok((mut songs, desc)) => {
                                    if songs.len() > cap {
                                        songs.truncate(cap);
                                    }
                                    json_out.insert(
                                        key.into(),
                                        json!({ "playlist_id": id, "desc": desc, "songs": songs }),
                                    );
                                    song_rows.extend(
                                        songs.iter().map(|v| searchtype::extract_row(1, v)),
                                    );
                                }
                                Err(e) => errors.push(format!("私人雷达歌单解析失败: {e:#}")),
                            },
                            None => errors.push(
                                "未找到私人雷达歌单（可 ncm info playlist <私人雷达链接> 手动浏览）".into(),
                            ),
                        }
                    }
                }
            }
            if opts.json {
                if kinds.len() == 1 && kinds[0] != RecKind::Toplist {
                    // 单非榜单源：直接输出该源的值（daily/fm 为数组，radar 为
                    // {playlist_id,desc,songs} 对象），保持旧 daily JSON 形状
                    let v = json_out
                        .values()
                        .next()
                        .cloned()
                        .unwrap_or(Value::Array(vec![]));
                    println!("{}", serde_json::to_string_pretty(&v)?);
                } else {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&Value::Object(json_out))?
                    );
                }
                if !errors.is_empty() {
                    bail!("{}", errors.join("；"));
                }
                return Ok(0);
            }
            let rows: Vec<searchtype::RenderRow> = song_rows.into_iter().chain(topo_rows).collect();
            if rows.is_empty() {
                if errors.is_empty() {
                    bail!("推荐内容为空（每日推荐/雷达需登录: ncm login）");
                }
                // 错误文案自身常带括号，用分号衔接登录提示，避免出现双括号
                bail!("{}；每日推荐/雷达需登录: ncm login", errors.join("；"));
            }
            print_render_table(&rows);
            for e in &errors {
                ui::info(e);
            }
            ui::info("下载: ncm download -d 编号  ·  浏览: ncm info playlist <ID>");
            Ok(0)
        }
        Some(Commands::Play {
            target,
            daily,
            file,
            limit,
            mode,
            player,
            quality,
            json,
            save,
            output,
            no_lyric,
            roam,
            player_args,
        }) => {
            if json && save {
                bail!("--json 与 --save 互斥");
            }
            let quality = quality.unwrap_or_else(config::default_quality);
            let _ = quality_br(&quality)?;
            // 初始播放状态（#25/#27 拍板，m1187 两轴化）：-T > config play.mode > 默认顺序播放；
            // set_play_state 供 feed/Tab 读，mpv 启动参数在 args 构造处下发
            let init_state = mode
                .as_deref()
                .and_then(player::PlayState::parse)
                .or_else(|| {
                    config::get("play.mode")
                        .ok()
                        .flatten()
                        .and_then(|v| player::PlayState::parse(&v))
                })
                .unwrap_or_default();
            player::set_play_state(init_state);
            // 心动起始曲 key（m1200：heart:KEY，KEY 只在我喜欢列表内搜索定位；
            // 与 init_state 同源——-T 优先，其次 config play.mode）
            let heart_key = mode
                .as_deref()
                .map(str::to_string)
                .or_else(|| config::get("play.mode").ok().flatten())
                .and_then(|v| player::PlayState::heart_key(&v));
            // 下载目录：-o > config download-dir > 当前目录（--save 与快捷下载共用）
            let out_dir = output
                .clone()
                .or_else(config::download_dir)
                .unwrap_or_else(|| PathBuf::from("."));
            // 透传参数要求 UTF-8（与内部 args: Vec<String> 统一，避免静默失真）
            let player_args: Vec<String> = player_args
                .iter()
                .map(|a| {
                    a.to_str().map(str::to_string).with_context(|| {
                        format!("透传参数含非 UTF-8 字节: {}", a.to_string_lossy())
                    })
                })
                .collect::<Result<_>>()?;
            // guard 续喂成功计数（播放完毕报告用；仅 mpv+unix 分支会累加）
            let fed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            // VIP 备用号：当前号非 VIP 且存有其他 VIP profile 时探测（并发，一次），
            // 逐曲官方取址失败(-110/无地址/试听)换 B 重取，仍失败才走第三方兜底；
            // A 自身是 VIP 或仅一个 profile 时零开销跳过
            let vip_ncm: Option<Ncm> =
                if ncm.vip_status().await.unwrap_or(false) || session::list_profiles().len() <= 1 {
                    None
                } else {
                    detect_vip_profile().await.and_then(|p| {
                        let cookie = session::load_profile(Some(&p))?;
                        Ncm::with_cookie(Some(&cookie)).ok()
                    })
                };
            // 快捷下载用 download 板块凭据（可与播放板块不同，如 VIP 下载号）
            #[cfg(unix)]
            let dl_ncm = Ncm::with_cookie(
                session::resolve_auth_for(
                    "download",
                    session.as_deref(),
                    cookie.as_deref(),
                    user.as_deref(),
                )?
                .as_deref(),
            )?;

            // 1) 收集播放队列：命令行目标 + 文件目标拼接
            let mut targets: Vec<String> = target;
            if let Some(fp) = &file {
                let content = std::fs::read_to_string(fp)
                    .with_context(|| format!("读取目标文件失败: {}", fp.display()))?;
                for line in content.lines() {
                    let t = line.trim();
                    if !t.is_empty() && !t.starts_with('#') {
                        targets.push(t.to_string());
                    }
                }
            }
            if targets.is_empty() && !daily && !roam {
                bail!("未指定播放目标（歌曲 ID/链接/关键词、-f 文件，或 --daily 每日推荐 / --roam 私人漫游）");
            }
            hint_legacy_alias(&targets, true);
            let mut sp_collect = ui::Spinner::start("读取播放队列…");

            let mut songs: Vec<Value> = Vec::new();
            let mut descs: Vec<String> = Vec::new();
            // --daily：每日推荐置于队首（与其它目标叠加）
            if daily {
                let s = ncm.daily_songs().await?;
                if s.is_empty() {
                    bail!("每日推荐为空（该接口需登录：ncm login --session/--cookie）");
                }
                descs.push("每日推荐".to_string());
                songs.extend(s);
            }
            // #23/#24：单目标失败记录后继续（仿 run_batch），首个空结果不再整断垮掉；
            // 纯数字目标 id 查询失败/空 → 降级当关键词搜索（数字歌单场景，有效 id 仍优先）
            let mut target_errs: Vec<String> = Vec::new();
            // 多源（多 target / --daily / --roam 混编）时 resolve 全量拉——
            // -r 段落是对拼接后总列表的选举，逐源各截右端最大会错位（m1200/m1334）；
            // 单源保持 O(start+count) 截 id 优化（大歌单首首开播不吃全量详情）
            let multi_source = targets.len() + usize::from(daily) + usize::from(roam) > 1;
            for t in &targets {
                let fetch = if multi_source { 0 } else { limit.fetch_count() };
                let batch: Vec<Value> = if is_target_like(t) {
                    let id_res = resolve_target(&ncm, t, false, fetch).await;
                    let is_num = !t.is_empty() && t.chars().all(|c| c.is_ascii_digit());
                    match id_res {
                        Ok((found, d)) if !found.is_empty() => {
                            descs.push(d);
                            found
                        }
                        other => {
                            if is_num {
                                let n = if limit.fetch_count() > 0 {
                                    limit.fetch_count() as u32
                                } else {
                                    1
                                };
                                match ncm.search(t, n).await {
                                    Ok(f) if !f.is_empty() => {
                                        descs.push(format!("搜索 “{t}”"));
                                        f
                                    }
                                    _ => {
                                        target_errs.push(format!("未搜索到结果: {t}"));
                                        continue;
                                    }
                                }
                            } else {
                                match other {
                                    Ok((_, d)) => {
                                        target_errs.push(format!("“{d}” 没有可播放的曲目"));
                                    }
                                    Err(e) => target_errs.push(format!("{t}: {e:#}")),
                                }
                                continue;
                            }
                        }
                    }
                } else {
                    let n = if limit.fetch_count() > 0 {
                        limit.fetch_count() as u32
                    } else {
                        1
                    };
                    match ncm.search(t, n).await {
                        Ok(found) if !found.is_empty() => {
                            descs.push(format!("搜索 “{t}”"));
                            found
                        }
                        Ok(_) => {
                            target_errs.push(format!("未搜索到结果: {t}"));
                            continue;
                        }
                        Err(e) => {
                            target_errs.push(format!("{t}: {e:#}"));
                            continue;
                        }
                    }
                };
                songs.extend(batch);
            }
            for e in &target_errs {
                ui::fail(&format!("目标解析失败 · {e}"));
            }
            // 纯 --roam（无其它目标）：私人FM 首批即队列
            if songs.is_empty() && roam {
                let s = ncm
                    .radio_songs(&config::fm_mode(), &config::fm_scene(), config::fm_limit())
                    .await?;
                if s.is_empty() {
                    bail!("私人FM为空（该接口需登录：ncm login --session/--cookie）");
                }
                descs.push("私人漫游".to_string());
                songs.extend(s);
            }
            let desc = descs.join(" + ");
            // 播放「我喜欢的音乐」时切曲行强制隐藏 ♥（整份歌单都是已收藏，无信息量）
            let is_loves_playlist = descs.iter().any(|d| d.starts_with("歌单 我喜欢的音乐（"));
            // 段落选举（m1200 sed 语义）：原始列表获取后、模式处理前统一截取
            limit.apply(&mut songs);
            if songs.is_empty() {
                bail!("没有可播放的曲目");
            }
            // 心动模式初始化（m1200）：仅「我喜欢的音乐」可开（官方接口限定）；
            // pid=歌单 id（intelligence 必选）、seed=heart:KEY 或列表首曲——
            // 推荐以起始曲为种子做偏向，不随后续当前曲漂移
            player::set_loves(is_loves_playlist);
            if init_state.cycle == player::Cycle::Heart && !is_loves_playlist {
                bail!("心动模式仅支持「我喜欢的音乐」歌单，当前列表：{desc}");
            }
            if is_loves_playlist {
                let pid = descs
                    .iter()
                    .find_map(|d| {
                        d.strip_prefix("歌单 我喜欢的音乐（")
                            .and_then(|r| r.strip_suffix('）'))
                    })
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                // seed：heart:KEY——纯数字当歌 id 直接用；否则关键词只在当前
                // 我喜欢列表（songs）里按歌名/艺术家匹配，**匹配不到即失败**
                //（用户明确指定的起始曲不能静默换曲）；无 key 才回退首曲
                let seed = match heart_key.as_deref() {
                    None => songs.first().and_then(|s| s["id"].as_u64()).unwrap_or(0),
                    Some(key) => {
                        if let Ok(id) = key.parse::<u64>() {
                            id
                        } else {
                            let kl = key.to_lowercase();
                            songs
                                .iter()
                                .find(|s| {
                                    let title = s["name"].as_str().unwrap_or("").to_lowercase();
                                    let artists = s["ar"]
                                        .as_array()
                                        .map(|a| {
                                            a.iter()
                                                .filter_map(|x| x["name"].as_str())
                                                .collect::<Vec<_>>()
                                                .join(" ")
                                                .to_lowercase()
                                        })
                                        .unwrap_or_default();
                                    title.contains(&kl) || artists.contains(&kl)
                                })
                                .and_then(|s| s["id"].as_u64())
                                .unwrap_or(0)
                        }
                    }
                };
                if seed == 0 && init_state.cycle == player::Cycle::Heart {
                    bail!("心动起始曲获取失败：heart:KEY 未在「我喜欢」中匹配到曲目");
                }
                player::set_heart(seed, pid);
            }
            // 随机模式入队洗牌（#26）：mpv shuffle 恒 no，入队序 = mpv 序保持同序；
            // Tab 运行期切随机走 guard ShuffleTail（洗尾部+重建 mpv 尾部）
            if init_state.effective_shuffle() && songs.len() > 1 {
                shuffle_slice(&mut songs);
            }
            let tracks: Vec<Track> = songs.iter().map(Track::from_json).collect();
            let total = tracks.len();

            // 2) JSON 模式：全量取址输出队列
            if json {
                let results = fetch_urls(&ncm, vip_ncm.as_ref(), &tracks, &quality).await;
                let mut arr: Vec<Value> = Vec::with_capacity(total);
                for (t, r) in tracks.iter().zip(results) {
                    match r {
                        Ok((url, br, source)) => arr.push(json!({
                            "id": t.id,
                            "name": t.title,
                            "artists": t.artists,
                            "album": t.album,
                            "url": url,
                            "br": br,
                            "source": source,
                        })),
                        Err(reason) => arr.push(json!({
                            "id": t.id,
                            "name": t.title,
                            "error": reason,
                        })),
                    }
                }
                println!("{}", serde_json::to_string_pretty(&Value::Array(arr))?);
                return Ok(0);
            }

            // 3) 播放器探测（无播放器直接打印地址，省去下载/取歌词）
            let Some((prog, base_args)) = find_player(player.as_deref()) else {
                ui::info(
                    "未找到播放器（可安装 mpv/ffplay 或用 --player/$NCM_PLAYER 指定），队列地址:",
                );
                let urls = fetch_urls(&ncm, vip_ncm.as_ref(), &tracks, &quality).await;
                for (t, r) in tracks.iter().zip(urls) {
                    match r {
                        Ok((url, _, _)) => println!("{} - {}\t{url}", t.title, t.artists),
                        Err(reason) => println!("{} - {}\t[失败: {reason}]", t.title, t.artists),
                    }
                }
                return Ok(0);
            };
            let is_mpv = std::path::Path::new(&prog)
                .file_name()
                .is_some_and(|f| f == "mpv");
            let is_ffplay = std::path::Path::new(&prog)
                .file_name()
                .is_some_and(|f| f == "ffplay");

            // 4) 播放来源：--save 先下载（失败回落在线地址）；否则在线取址
            let mut slots: Vec<Slot> = tracks
                .iter()
                .map(|t| (format!("{} - {}", t.title, t.artists), Err(String::new())))
                .collect();
            if save {
                let dl_opts = DownloadArgs {
                    limit: 0,
                    output: Some(out_dir.clone()),
                    lrc_dir: Vec::new(),
                    lrcs: LRC_DEFAULT.to_string(),
                    no_lrc: false,
                    only_lrc: false,
                    quality: Some(quality.clone()),
                    quiet: false,
                    dry_run: false,
                    template: "{artists} - {track}".to_string(),
                    skip_existing: true,
                    allow_trial: false,
                    artist: false,
                    json: false,
                    download: None,
                    jobs: Some(1),
                    yes: false,
                    m3u: None,
                };
                let (_code, items) = download_songs(
                    &ncm,
                    songs.clone(),
                    vec![format!("{desc} 下载到 {}", out_dir.display())],
                    dl_opts,
                )
                .await?;
                for (slot, item) in slots.iter_mut().zip(items.iter()) {
                    if let Some(p) = &item.audio {
                        slot.1 = Ok((PlaySrc::File(PathBuf::from(p)), "本地文件".into(), 0));
                    }
                }
            }
            // -n 封顶总播放（m1350 拍板）：显式范围 → 选举后的真实总量，
            // 心动/漫游续入到此量即停；`-n 0`（segs 空）→ 0=不封顶保持无限流
            let play_limit = if limit.is_explicit() { songs.len() } else { 0 };
            // 原始 JSON 早释放（m1217 内存审计 113②）：入队只需 tracks，
            // songs 此后无引用——800 首 1-5MB 不再驻留到收尾
            drop(songs);
            // 分批取址（m1196 首首优先开播）：mpv+unix 下只取第 1 首在线地址
            // 即 spawn mpv 出声——感知开播耗时 = 首首单首，而非全批最慢首
            // （原 prefetch=6 需 6 首全取完 12-20s+）；其余曲进 pending 由
            // guard 续取流水线（`while pos+8>count`，#29）边播边取，网易直链
            // 10 分钟过期的 403 雪崩问题天然覆盖（随播随取不囤积）
            let batching = cfg!(unix) && is_mpv;
            let prefetch = if batching { 1 } else { usize::MAX };
            let missing: Vec<usize> = slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.1.is_err())
                .map(|(i, _)| i)
                .collect();
            if !missing.is_empty() {
                let sub: Vec<Track> = missing
                    .iter()
                    .take(prefetch)
                    .map(|&i| tracks[i].clone())
                    .collect();
                if !save {
                    ui::step(&format!(
                        "取址 · {desc} · 首曲开播（余 {} 首随播随取）",
                        missing.len().saturating_sub(sub.len())
                    ));
                }
                let got = fetch_urls(&ncm, vip_ncm.as_ref(), &sub, &quality).await;
                for (idx, r) in missing.iter().take(prefetch).zip(got) {
                    slots[*idx].1 = r.map(|(url, br, src)| (PlaySrc::Url(url), src, br));
                }
            }

            // 5) 汇总成功/失败；分批模式下超出预取窗口的曲进 pending 随播随取
            let mut entries: Vec<(String, PlaySrc, String, u64)> = Vec::new();
            let mut play_tracks: Vec<Track> = Vec::new();
            let mut failed: Vec<String> = Vec::new();
            let mut pending: std::collections::VecDeque<PendingItem> =
                std::collections::VecDeque::new();
            let mut fed_urls = 0usize;
            let mut cutoff = false;
            for ((label, src), t) in slots.into_iter().zip(tracks) {
                match src {
                    Ok((s, source, br)) => {
                        if cutoff {
                            // 预取窗口后的曲（含本地文件）延后 append，保持播放顺序
                            pending.push_back(PendingItem {
                                label,
                                src: s,
                                track: t,
                            });
                            continue;
                        }
                        let is_url = matches!(s, PlaySrc::Url(_));
                        entries.push((label, s, source, br));
                        play_tracks.push(t);
                        if is_url {
                            fed_urls += 1;
                            if fed_urls >= prefetch {
                                cutoff = true;
                            }
                        }
                    }
                    Err(reason) if !reason.is_empty() => failed.push(format!("{label} · {reason}")),
                    Err(_) if batching => pending.push_back(PendingItem {
                        label,
                        src: PlaySrc::Url(String::new()),
                        track: t,
                    }),
                    Err(_) => failed.push(format!("{label} · 无播放地址")),
                }
            }
            for f in &failed {
                ui::skip(f);
            }
            if entries.is_empty() {
                bail!("全部曲目取址失败，无法播放");
            }
            // 共享播放状态：srcs 与 queue/mpv 播放列表按索引对齐（暂停刷新换 URL、
            // 异常退出重试续播都靠它定位每首的来源）；last_played 记 guard 观测到的
            // 最后播放位（usize::MAX=未知，guard 未跑起来就死时从 0 重来）；
            // pending 改共享：guard 续喂消费，重试时读剩余量判断是否还有得播
            let srcs: std::sync::Arc<std::sync::RwLock<Vec<PlaySrc>>> = std::sync::Arc::new(
                std::sync::RwLock::new(entries.iter().map(|(_, s, _, _)| s.clone()).collect()),
            );
            let last_played = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(usize::MAX));
            let pending = std::sync::Arc::new(std::sync::Mutex::new(pending));
            // 心动模式（m1200）：播放流=基于起始曲的推荐流，原列表只做 seed/pool
            //——启动即把 pending 暂存进 heart_stash（106-B1/B2：旧 clear 不可逆，
            // 改 stash 后 Tab 切出可恢复）：否则 800+ 首原列表在 pos+8 续取下逐首播完
            //（推荐要等 pending 空才触发），心动形同顺序播放
            let heart_stash =
                std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::<
                    PendingItem,
                >::new()));
            if init_state.cycle == player::Cycle::Heart {
                let mut p = pending.lock().unwrap_or_else(|e| e.into_inner());
                let mut s = heart_stash.lock().unwrap_or_else(|e| e.into_inner());
                let n = p.len();
                s.append(&mut p); // 原列表待播整体移入 stash，pending 清空
                log::info("nav", &format!("启动心动：暂存 {n} 首原列表待播"));
            }

            // 6) 歌词预取（mpv + unix 下 IPC 底行：有词滚歌词，无词显示歌名占位）
            let want_ipc = !no_lyric && is_mpv && cfg!(unix);
            let lyric_tracks: Option<std::sync::Arc<std::sync::RwLock<Vec<player::LyricTrack>>>> =
                if want_ipc {
                    let ids: Vec<u64> = play_tracks.iter().map(|t| t.id).collect();
                    let got = fetch_lyrics(&ncm, &ids).await;
                    let lts: Vec<player::LyricTrack> = play_tracks
                        .iter()
                        .zip(got)
                        .map(|(t, lines)| player::LyricTrack {
                            label: format!("{} - {}", t.title, t.artists),
                            lines: lines.unwrap_or_default(),
                            id: t.id,
                            like_count: t.like_count,
                            red_fetched: false,
                            comment_count: None,
                            cmt_fetched: false,
                        })
                        .collect();
                    Some(std::sync::Arc::new(std::sync::RwLock::new(lts)))
                } else {
                    None
                };
            let want_lyric = lyric_tracks.is_some();
            // 共享红心状态：切曲行 ♥ 显示、l 键预判、like 成功就地维护
            let liked: player::SharedLiked =
                std::sync::Arc::new(std::sync::RwLock::new(player::LikedCtx {
                    ids: std::collections::HashSet::new(),
                    red_pid: None,
                    loaded: false,
                }));
            // 异步加载红心集合（登录态）：whoami → 红心歌单 → trackIds 一次拉全量；
            // 加载完成前切曲行不带 ♥，完成后自动出现（不阻塞开播）
            {
                let liked = liked.clone();
                let loader = ncm.clone();
                tokio::spawn(async move {
                    let Ok(Some((uid, _))) = loader.whoami().await else {
                        return;
                    };
                    let Ok(lists) = loader.user_playlists(uid).await else {
                        return;
                    };
                    let Some(pid) = lists
                        .iter()
                        .find(|p| p["name"].as_str() == Some("我喜欢的音乐"))
                        .and_then(|p| p["id"].as_u64())
                    else {
                        return;
                    };
                    if let Ok(ids) = loader.playlist_ids(pid).await {
                        let mut g = liked.write().unwrap_or_else(|e| e.into_inner());
                        g.ids = ids.into_iter().collect();
                        g.red_pid = Some(pid);
                        g.loaded = true;
                        drop(g);
                        // 加载完成即重画：暂停/无 time-pos 时状态栏 ♥ 也要立刻出现
                        player::mark_dirty();
                    }
                });
            }
            // 快捷下载队列：(曲 id, 标签, 喜欢人数)，与 mpv 播放列表索引对齐（guard 续入时同步 push）
            let queue: std::sync::Arc<std::sync::RwLock<Vec<(u64, String, u64)>>> =
                std::sync::Arc::new(std::sync::RwLock::new(
                    play_tracks
                        .iter()
                        .map(|t| {
                            (
                                t.id,
                                format!("{} - {}", t.title, t.artists),
                                t.like_count.unwrap_or(0),
                            )
                        })
                        .collect(),
                ));

            // 7) 启动播放
            let locations: Vec<String> = entries.iter().map(|(_, s, _, _)| s.loc()).collect();
            let n_play = entries.len();
            let n_queue = n_play + pending.lock().unwrap_or_else(|e| e.into_inner()).len();
            sp_collect.shutdown();
            ui::blank();
            ui::step(&format!("播放 · {desc}"));
            ui::kv("队列", &format!("{n_queue} 首 · {prog}"));
            ui::kv("模式", init_state.name()); // 106-D7：启动显示初始模式（两轴态）
                                               // 开播异步展示当前曲热度：红心状态 + 评论总数（不阻塞开播，
                                               // 查到后经 toast 在第二行短暂显示；匿名时仅评论数）
                                               // 红心状态受 play.show-liked 门控（关闭时免 3 次 API）；红心歌单
                                               // 模式下歌单内即已收藏，直接显示不查接口
            #[cfg(unix)]
            {
                let info_ncm = ncm.clone();
                let first_id = play_tracks.first().map(|t| t.id);
                let show_heart = config::play_show_liked();
                tokio::spawn(async move {
                    let Some(id) = first_id else { return };
                    let mut parts: Vec<String> = Vec::new();
                    if show_heart {
                        if is_loves_playlist {
                            parts.push(format!("已喜欢 {}", config::play_heart_symbol()));
                        } else if let Ok(Some((uid, _))) = info_ncm.whoami().await {
                            if let Ok(lists) = info_ncm.user_playlists(uid).await {
                                let pid = lists
                                    .iter()
                                    .find(|p| p["name"].as_str() == Some("我喜欢的音乐"))
                                    .and_then(|p| p["id"].as_u64());
                                if let Some(pid) = pid {
                                    match info_ncm.song_in_playlist(pid, id).await {
                                        Ok(true) => parts.push(format!(
                                            "已喜欢 {}",
                                            config::play_heart_symbol()
                                        )),
                                        Ok(false) => parts.push("未喜欢".into()),
                                        Err(_) => {}
                                    }
                                }
                            }
                        }
                    }
                    if let Ok((_, total)) = info_ncm.song_comments(id, 1).await {
                        let s = if total >= 10_000 {
                            format!("{:.1}万", total as f64 / 10_000.0)
                        } else {
                            total.to_string()
                        };
                        parts.push(format!("评论 {s}"));
                    }
                    if !parts.is_empty() {
                        crate::player::toast(&format!("♪ {}", parts.join(" · ")));
                    }
                });
            }
            // 播放队列卡片：队列能在一屏内放下就逐首全列，否则只留摘要
            //（半截列表比不显示更乱；当前曲目/进度已由播放底行常驻显示）
            let show_all = n_queue <= ui::term_rows().saturating_sub(10);
            let show_n = if show_all { n_play } else { 0 };
            for (i, (label, _, source, _)) in entries.iter().take(show_n).enumerate() {
                let trial = if source.contains("试听") {
                    format!(" {}", ui::warn("△ 30s试听"))
                } else {
                    String::new()
                };
                // 热度：like_count > 0 时显示 *N（N 为喜欢人数，>1万缩写为 x.x万）
                let heat = match play_tracks[i].like_count {
                    Some(lc) if lc > 0 => {
                        let s = if lc >= 10_000 {
                            format!("{:.1}万", lc as f64 / 10_000.0)
                        } else {
                            lc.to_string()
                        };
                        format!(
                            " {}",
                            ui::soft_blue(&format!("{}{s}", config::play_heat_symbol()))
                        )
                    }
                    _ => String::new(),
                };
                // 序号右对齐到 4 列 + 2 空格，与 kv 行的值列（第 8 列）严格对齐
                ui::info(&format!(
                    "{:>4}  {label}{heat}{trial}",
                    format!("{}.", i + 1)
                ));
            }
            if !show_all {
                ui::kv("列表", "已折叠（终端高度不足）");
            }
            if !pending.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                ui::kv("提示", "分批加载 · 链接过期前自动续取后段曲目");
            }
            if is_mpv {
                #[cfg(unix)]
                ui::kv(
                    "键位",
                    "空格 暂停 · ←/→ 快退快进 · </> 切曲 · ? 完整键位 · q 退出",
                );
                #[cfg(not(unix))]
                ui::kv("键位", "空格 暂停 · ←/→ 快退快进 · </> 切曲 · q 退出");
            }
            if !no_lyric && !cfg!(unix) && is_mpv {
                ui::kv("歌词", "当前平台不支持 mpv IPC 同步，已跳过");
            } else if lyric_tracks.is_some() && !is_mpv {
                ui::kv("歌词", "同步需要 mpv（当前播放器无 IPC），已跳过");
            }

            let mut args: Vec<String> = base_args.clone();
            let sock = player::socket_path();
            if is_mpv {
                // 初始播放模式三属性（#25）：启动命令行下发免 IPC 时序竞态，
                // 播放中 Tab 切换走 set_property（player::apply_play_mode）
                for (k, v) in init_state.props() {
                    args.push(format!("--{k}={v}"));
                }
                // 抑制 mpv 状态/info 行防止刷屏（歌词底行或每首提示接管输出）；
                // 只放行 error + 音频模块 warn，stderr 经 spawn_stderr_filter 过滤
                // 后以 toast 打出（如无法识别音频设备），不再直写终端打乱 overlay
                args.push("--term-status-msg=".to_string());
                args.push("--msg-level=all=error,ao=warn,ad=warn".to_string());
                // 禁 mpv 自带终端着色（toast 统一重上灰，防红色串色）
                args.push("--msg-color=no".to_string());
                // mpv 的 terminal input 在本环境不初始化（不读 tty），键入只被内核
                // 回显后遭 overlay 擦除；改由 ncm 键盘接管，mpv 侧禁自读防双端抢键
                #[cfg(unix)]
                args.push("--input-terminal=no".to_string());
                // 直链交给 ffmpeg：禁用 ytdl 解析（坏掉的 yt-dlp 只会刷 traceback）
                args.push("--ytdl=no".to_string());
                // 网络流 10s 无数据放弃（防网络波动时 mpv 无限挂起不出声）
                args.push("--network-timeout=10".to_string());
                // 预开播放列表下一条：按 > 跳过时新曲已就绪，无需等冷加载缓冲
                args.push("--prefetch-playlist=yes".to_string());
                // demuxer 缓存上限：默认 ~150MiB 且随播放列表只增不减（长跑
                // 内存审计 111 头号元凶），压到 64MiB——预取两三首足够，
                // 长跑 RSS 不再随已播曲数阶梯上涨
                args.push("--demuxer-max-bytes=64MiB".to_string());
            }
            // 守护任务：续取/漫游 + 快捷下载消费（都需要 IPC socket）
            #[cfg(unix)]
            let guard_needed = is_mpv;
            #[cfg(not(unix))]
            let guard_needed = false;
            if is_mpv && (want_lyric || guard_needed) {
                player::cleanup_socket(&sock);
                args.push(format!("--input-ipc-server={}", sock.display()));
            }
            let mut overlay = if want_lyric {
                args.push("--term-playing-msg=".to_string());
                // 切曲行显示配置：符号可配；♥ 受 show-liked 门控，红心歌单
                // 模式也显示（集合未就绪时先按已收藏显示，避免 \ 占位困惑）
                let disp = player::DisplayCfg {
                    heart_sym: config::play_heart_symbol(),
                    heat_sym: config::play_heat_symbol(),
                    show_heart: config::play_show_liked(),
                    in_loves: is_loves_playlist,
                    show_comments: config::play_show_comments(),
                };
                Some(player::spawn_overlay(
                    sock.clone(),
                    lyric_tracks.clone().expect("want_lyric 保证 Some"),
                    liked.clone(),
                    ncm.clone(),
                    disp,
                ))
            } else if is_mpv {
                // 无歌词 IPC 时用 mpv 模板每首打一行，兼作切曲提示
                args.push(
                    "--term-playing-msg=♪ [${playlist-pos}/${playlist-count}] ${media-title}"
                        .to_string(),
                );
                None
            } else {
                None
            };
            // 透传用户参数：置于内置参数之后（mpv 同名选项后者生效）；ffplay 选项不兼容，忽略并提示
            if !player_args.is_empty() {
                if is_ffplay {
                    ui::info("透传参数仅支持 mpv（ffplay 选项体系不同），已忽略");
                    log::warn("mpv", &format!("ffplay 不兼容，忽略透传 {player_args:?}"));
                } else {
                    log::info("mpv", &format!("透传参数 {player_args:?}"));
                    args.extend(player_args);
                }
            }
            // 播放守护：pending 随播随取（在线地址现取防过期）+ 可选漫游接FM
            // + 键盘接管（ipc_send/ipc_get 为 unix 实现，Windows 仅提示不支持）
            #[cfg(unix)]
            let raw_guard = if guard_needed && std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                player::RawGuard::enable()
            } else {
                None
            };
            #[cfg(unix)]
            let (mut guard_handle, mut key_reader, quick_tasks) = if guard_needed {
                if roam {
                    ui::kv("漫游", "队列将尽时自动接私人FM续播");
                }
                // 快捷下载/收藏任务句柄：播放器退出后 join，防 .part 截断
                let quick_tasks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<
                    tokio::task::JoinHandle<()>,
                >::new(
                )));
                // 键盘 < 的回退请求队列（key_reader 推目标位，guard 消费）
                let nav: std::sync::Arc<
                    std::sync::Mutex<std::collections::VecDeque<player::NavCmd>>,
                > = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
                // 直链取址时间戳共享表（120）：按键线程 < > 新鲜度判据与
                // guard refresh_entry TTL 同源
                let fetched: std::sync::Arc<
                    std::sync::Mutex<std::collections::HashMap<u64, std::time::Instant>>,
                > = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
                // 键盘接管：raw 模式就绪才接管（非 TTY 场景按键本就到不了）
                let key_reader = raw_guard.as_ref().map(|_| {
                    player::spawn_key_reader(
                        sock.clone(),
                        config::play_download_key(),
                        config::play_like_key(),
                        config::play_unlike_key(),
                        config::play_trash_key(),
                        queue.clone(),
                        nav.clone(),
                        fetched.clone(),
                    )
                });
                let handle = Some(tokio::spawn(guard_loop(
                    sock.clone(),
                    ncm.clone(),
                    vip_ncm.clone(),
                    lyric_tracks.clone(),
                    quality.clone(),
                    pending.clone(),
                    heart_stash.clone(),
                    roam,
                    fed.clone(),
                    queue.clone(),
                    srcs.clone(),
                    last_played.clone(),
                    dl_ncm.clone(),
                    out_dir.clone(),
                    quick_tasks.clone(),
                    liked.clone(),
                    nav.clone(),
                    fetched.clone(),
                    play_limit,
                )));
                (handle, key_reader, Some(quick_tasks))
            } else {
                if roam {
                    ui::info("漫游需要 mpv（当前播放器无 IPC 接口），已忽略");
                }
                (None, None, None)
            };
            #[cfg(not(unix))]
            let quick_tasks: Option<
                std::sync::Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
            > = None;
            #[cfg(not(unix))]
            let mut guard_handle: Option<tokio::task::JoinHandle<()>> = {
                if roam {
                    ui::info("播放漫游暂不支持当前平台（需要 unix + mpv IPC），已忽略");
                }
                let _ = (&lyric_tracks, &pending, &queue);
                None
            };

            let status = if is_ffplay {
                // ffplay 不支持播放列表：逐首串行（首尾相接）
                let mut last = None;
                for loc in &locations {
                    let mut cmd = tokio::process::Command::new(&prog);
                    cmd.args(&args)
                        .arg(loc)
                        .stderr(std::process::Stdio::piped());
                    let mut child = cmd
                        .spawn()
                        .with_context(|| format!("启动播放器失败: {prog}"))?;
                    // stderr 过滤：错误/设备信息走 toast，不直写终端打乱底行
                    let log = child.stderr.take().map(player::spawn_output_filter);
                    let r = child.wait().await.context("等待播放器失败")?;
                    if let Some(h) = log {
                        h.abort();
                    }
                    last = Some(r);
                    if !r.success() {
                        break;
                    }
                }
                last.context("ffplay 未启动")?
            } else {
                // mpv / 自定义播放器：一次性喂入全部地址（mpv 自动建播放列表）；
                // 异常退出自动重试续播（共 3 次尝试）——仅 mpv+IPC 场景（guard 在跑、
                // last_played 有观测）；用户 q/Ctrl+C 退出或正常播完不重试
                let can_retry = cfg!(unix) && is_mpv;
                log::info(
                    "mpv",
                    &format!(
                        "spawn prog={prog} 参数{}项 locations={}",
                        args.len(),
                        locations.len()
                    ),
                );
                let wanted_flac_retry = matches!(quality.as_str(), "lossless" | "hires");
                let mut attempt = 1u32;
                let mut cur_locations = locations;
                let status = loop {
                    // respawn 按当前播放状态重建三属性（106-B3）：启动 args 固化了
                    // 启动时的循环/随机态，运行期 Tab/S 改过后重试不得带回旧值；
                    // 自定义播放器启动时不注入三属性，同样不加（仅 mpv）
                    if is_mpv {
                        apply_state_to_args(&mut args, player::play_state());
                    }
                    let mut cmd = tokio::process::Command::new(&prog);
                    cmd.args(&args)
                        .args(&cur_locations)
                        .stderr(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::piped());
                    let mut child = cmd
                        .spawn()
                        .with_context(|| format!("启动播放器失败: {prog}"))?;
                    // stderr/stdout 都收进过滤器：错误/音频设备等有用行经 toast 打出，
                    // 其余噪声丢弃，防任何一路直写终端打乱歌词底行
                    let log = child.stderr.take().map(player::spawn_output_filter);
                    let log2 = child.stdout.take().map(player::spawn_output_filter);
                    let status = child.wait().await.context("等待播放器失败")?;
                    if let Some(h) = log {
                        // EOF 随 mpv 退出自然结束；等一拍让末尾错误行打完再回收
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        h.abort();
                    }
                    if let Some(h) = log2 {
                        h.abort();
                    }
                    if !can_retry || player::USER_QUIT.load(std::sync::atomic::Ordering::Relaxed) {
                        break status;
                    }
                    // 退出时的剩余量：start 之后的已入队曲 + 未喂完的 pending
                    let start = {
                        let lp = last_played.load(std::sync::atomic::Ordering::Relaxed);
                        if lp == usize::MAX {
                            0
                        } else {
                            lp
                        }
                    };
                    let remain = {
                        let q = queue.read().unwrap_or_else(|e| e.into_inner());
                        let p = pending.lock().unwrap_or_else(|e| e.into_inner());
                        q.len().saturating_sub(start + 1) + p.len()
                    };
                    if remain == 0 {
                        break status; // 正常播完
                    }
                    if attempt >= 3 {
                        crate::player::toast(&format!(
                            "× 播放中断，重试 {attempt} 次仍未恢复，放弃"
                        ));
                        break status;
                    }
                    attempt += 1;
                    crate::player::toast(&format!(
                        "⚠ 播放中断，自动重试 {attempt}/3 · 重取剩余 {remain} 首"
                    ));
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    // 收掉旧任务与 socket，重建（overlay/key_reader/guard 都绑定旧连接）
                    if let Some(h) = guard_handle.take() {
                        h.abort();
                    }
                    #[cfg(unix)]
                    if let Some(h) = key_reader.take() {
                        h.abort();
                    }
                    if let Some(h) = overlay.take() {
                        h.abort();
                    }
                    player::cleanup_socket(&sock);
                    // 截断已播前缀：新 mpv 播放列表 = 剩余曲，索引 0 起重新对齐
                    {
                        let mut q = queue.write().unwrap_or_else(|e| e.into_inner());
                        let n = q.len();
                        q.drain(..start.min(n));
                        let mut s = srcs.write().unwrap_or_else(|e| e.into_inner());
                        let n = s.len();
                        s.drain(..start.min(n));
                        if let Some(ts) = &lyric_tracks {
                            let mut g = ts.write().unwrap_or_else(|e| e.into_inner());
                            let n = g.len();
                            g.drain(..start.min(n));
                        }
                    }
                    last_played.store(usize::MAX, std::sync::atomic::Ordering::Relaxed);
                    // 剩余曲重取地址：本地文件直用，在线 URL 现取（旧链已过期）；
                    // 取址失败的曲从三份对齐容器里同步剔除
                    let qsnap: Vec<(u64, String)> = {
                        let q = queue.read().unwrap_or_else(|e| e.into_inner());
                        q.iter()
                            .map(|(id, label, _)| (*id, label.clone()))
                            .collect()
                    };
                    let ssnap: Vec<PlaySrc> =
                        srcs.read().unwrap_or_else(|e| e.into_inner()).clone();
                    let mut new_locations: Vec<String> = Vec::new();
                    let mut drop_idx: Vec<usize> = Vec::new();
                    for (i, ((id, label), src)) in qsnap.iter().zip(ssnap.iter()).enumerate() {
                        match src {
                            PlaySrc::File(p) => new_locations.push(p.display().to_string()),
                            PlaySrc::Url(_) => {
                                let (row, _, _, _) = fetch_row(
                                    &ncm,
                                    vip_ncm.as_ref(),
                                    *id,
                                    &quality,
                                    true,
                                    wanted_flac_retry,
                                    true,
                                )
                                .await;
                                match row
                                    .as_ref()
                                    .and_then(|r| r["url"].as_str())
                                    .filter(|u| !u.is_empty())
                                    .map(String::from)
                                {
                                    Some(u) => {
                                        // srcs 同步新 URL：否则 mpv(新 URL) vs srcs(旧 URL)
                                        // 两指针全不等 → reconcile 无法归类放行不修，
                                        // 残影/缺项修不了、last_played 校正后仍可能漂
                                        srcs.write().unwrap_or_else(|e| e.into_inner())[i] =
                                            PlaySrc::Url(u.clone());
                                        new_locations.push(u);
                                    }
                                    None => {
                                        if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
                                            player::clear_overlay_rows();
                                        }
                                        ui::skip(&format!("{label} · 重试取址失败，已跳过"));
                                        drop_idx.push(i);
                                    }
                                }
                            }
                        }
                    }
                    for i in drop_idx.iter().rev() {
                        queue.write().unwrap_or_else(|e| e.into_inner()).remove(*i);
                        srcs.write().unwrap_or_else(|e| e.into_inner()).remove(*i);
                        if let Some(ts) = &lyric_tracks {
                            ts.write().unwrap_or_else(|e| e.into_inner()).remove(*i);
                        }
                    }
                    if new_locations.is_empty() {
                        crate::player::toast("× 剩余曲目全部取址失败，无法续播");
                        break status;
                    }
                    // 重建 overlay / 键盘接管 / guard（绑定新 socket）
                    #[cfg(unix)]
                    {
                        // 先中止旧 overlay（绑旧 socket）：防其未及时自停与新任务双写 stdout
                        if let Some(old) = overlay.take() {
                            old.abort();
                        }
                        overlay = if want_lyric {
                            let disp = player::DisplayCfg {
                                heart_sym: config::play_heart_symbol(),
                                heat_sym: config::play_heat_symbol(),
                                show_heart: config::play_show_liked(),
                                in_loves: is_loves_playlist,
                                show_comments: config::play_show_comments(),
                            };
                            Some(player::spawn_overlay(
                                sock.clone(),
                                lyric_tracks.clone().expect("want_lyric 保证 Some"),
                                liked.clone(),
                                ncm.clone(),
                                disp,
                            ))
                        } else {
                            None
                        };
                        if guard_needed {
                            let nav: std::sync::Arc<
                                std::sync::Mutex<std::collections::VecDeque<player::NavCmd>>,
                            > = std::sync::Arc::new(std::sync::Mutex::new(
                                std::collections::VecDeque::new(),
                            ));
                            // 直链取址时间戳共享表（120）：重试重建用新表——
                            // 剩余曲刚全量重取，map miss 只多走一次 Goto 快速路径
                            let fetched: std::sync::Arc<
                                std::sync::Mutex<
                                    std::collections::HashMap<u64, std::time::Instant>,
                                >,
                            > = std::sync::Arc::new(std::sync::Mutex::new(
                                std::collections::HashMap::new(),
                            ));
                            key_reader = raw_guard.as_ref().map(|_| {
                                player::spawn_key_reader(
                                    sock.clone(),
                                    config::play_download_key(),
                                    config::play_like_key(),
                                    config::play_unlike_key(),
                                    config::play_trash_key(),
                                    queue.clone(),
                                    nav.clone(),
                                    fetched.clone(),
                                )
                            });
                            guard_handle = Some(tokio::spawn(guard_loop(
                                sock.clone(),
                                ncm.clone(),
                                vip_ncm.clone(),
                                lyric_tracks.clone(),
                                quality.clone(),
                                pending.clone(),
                                heart_stash.clone(),
                                roam,
                                fed.clone(),
                                queue.clone(),
                                srcs.clone(),
                                last_played.clone(),
                                dl_ncm.clone(),
                                out_dir.clone(),
                                quick_tasks.clone().unwrap_or_else(|| {
                                    std::sync::Arc::new(std::sync::Mutex::new(Vec::new()))
                                }),
                                liked.clone(),
                                nav.clone(),
                                fetched.clone(),
                                play_limit,
                            )));
                        }
                    }
                    #[cfg(not(unix))]
                    let _ = (&overlay, &guard_handle);
                    cur_locations = new_locations;
                };
                status
            };
            if let Some(h) = guard_handle.take() {
                h.abort();
            }
            #[cfg(unix)]
            if let Some(l) = key_reader.take() {
                l.abort();
            }
            // 等快捷下载/收藏任务收尾：guard 已停不会再 spawn 新任务，
            // 限时 join 防下载未完 .part 被进程退出截断
            if let Some(tasks) = quick_tasks {
                let tasks = std::mem::take(&mut *tasks.lock().unwrap_or_else(|e| e.into_inner()));
                if !tasks.is_empty() {
                    ui::info("等待快捷下载/喜欢完成…");
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_secs(120),
                        futures_util::future::join_all(tasks),
                    )
                    .await;
                }
            }
            // 先中止 overlay 再清行：否则清完可能被它下一帧补画（与 clear 竞态）
            let had_overlay = overlay.is_some();
            #[cfg(unix)]
            if let Some(h) = overlay.take() {
                h.abort();
                // 等 task 真正退出（m1217 退出审计 S2）：abort 是异步的，
                // 不等 AliveGuard::drop 卸 sink，下方收尾行会写进 sink 槽
                // 而已死的 overlay 永不重画——「播放完毕」整行凭空丢失，
                // 表现为「不带任何报错退出」
                let _ = tokio::time::timeout(std::time::Duration::from_millis(500), h).await;
            }
            #[cfg(not(unix))]
            let _ = &overlay;
            if had_overlay && std::io::IsTerminal::is_terminal(&std::io::stderr()) {
                player::clear_overlay_rows();
            }
            player::cleanup_socket(&sock);
            if !status.success() && status.code().is_some_and(|c| c != 0) {
                ui::info(&format!("播放器退出码 {}", status.code().unwrap_or(0)));
            }
            if !failed.is_empty() {
                ui::info(&format!("（{} 首未播放，见上方跳过提示）", failed.len()));
            }
            // 收尾收据入日志（m1217 退出审计：收尾段原本零 log 调用，
            // 「莫名退出」在 run.log 查无对证——此行 + panic hook + RSS 心跳
            // 可一次性分清 S1-S8）
            log::info(
                "play",
                &format!(
                    "收尾 status={status:?} failed={} n_play={} overlay_active={}",
                    failed.len(),
                    n_play,
                    had_overlay
                ),
            );
            ui::ok(&format!(
                "播放完毕 · {} 首",
                n_play + fed.load(std::sync::atomic::Ordering::Relaxed)
            ));
            Ok(0)
        }
        Some(Commands::Info {
            action: InfoAction::Song { target, json },
        }) => {
            let _sp = ui::Spinner::start("读取歌曲详情…");
            ui::set_json(json);
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            let id = if let Ok(id) = target.parse::<u64>() {
                id
            } else {
                let found = if is_target_like(&target) {
                    resolve_target(&ncm, &target, false, 0).await?.0
                } else {
                    ncm.search(&target, 1).await?
                };
                match found.first() {
                    Some(s) => s["id"].as_u64().context("搜索结果没有歌曲 ID")?,
                    None => bail!("未找到: {target}"),
                }
            };
            let details = ncm.song_detail(&[id]).await?;
            let song = details.first().context("详情为空")?;
            if json {
                println!("{}", serde_json::to_string_pretty(song)?);
                return Ok(0);
            }
            let t = Track::from_json(song);
            let fee_raw = song["fee"].as_u64().unwrap_or(0);
            let fee = match fee_raw {
                0 => ui::good("免费"),
                1 => ui::warn("VIP"),
                4 => ui::warn("专辑购买"),
                8 => "低品免费".into(),
                n => format!("fee={n}"),
            };
            let mv = song["mv"]
                .as_u64()
                .filter(|m| *m > 0)
                .map(|m| m.to_string())
                .unwrap_or_else(|| "无".into());
            let maxbr = song["privilege"]["maxbr"]
                .as_u64()
                .or_else(|| song["maxbr"].as_u64())
                .map(|b| format!("{} kbps", b / 1000));
            let copyright = match song["copyright"].as_u64() {
                Some(0) => Some("翻唱/改编".to_string()),
                Some(2) => Some("网易云独家".to_string()),
                _ => None,
            };
            ui::step(&format!("♪ {} · {}", t.title, t.artists));
            let mut rows: Vec<Vec<String>> = vec![
                vec!["ID".into(), id.to_string()],
                vec!["歌名".into(), t.title],
                vec!["歌手".into(), t.artists],
                vec!["专辑".into(), t.album],
                vec!["时长".into(), hms(t.duration_ms)],
                vec!["费用".into(), fee],
                vec!["MV".into(), mv],
            ];
            if let Some(b) = maxbr {
                rows.push(vec!["最高音质".into(), b]);
            }
            if let Some(c) = copyright {
                rows.push(vec!["版权".into(), c]);
            }
            ui::table(&["字段", "值"], &rows);
            if matches!(fee_raw, 1 | 4) {
                ui::info("VIP 曲 · 配置 --mirror / NCM_MIRROR 可解锁完整音质");
            }
            Ok(0)
        }
        Some(Commands::Completions { shell }) => {
            use clap::CommandFactory;
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "ncm", &mut std::io::stdout());
            Ok(0)
        }
        Some(Commands::Info {
            action: InfoAction::Lyric { target },
        }) => {
            let _sp = ui::Spinner::start("读取歌词…");
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            let id = if let Ok(id) = target.parse::<u64>() {
                id
            } else {
                let found = if is_target_like(&target) {
                    resolve_target(&ncm, &target, false, 0).await?.0
                } else {
                    ncm.search(&target, 1).await?
                };
                match found.first() {
                    Some(s) => s["id"].as_u64().context("搜索结果没有歌曲 ID")?,
                    None => bail!("未找到: {target}"),
                }
            };
            let v = ncm.lyric(id).await?;
            let lrc = v["lrc"]["lyric"].as_str().context("该曲没有可用歌词")?;
            print!("{lrc}");
            Ok(0)
        }
        Some(Commands::Info {
            action:
                InfoAction::Comment {
                    target,
                    limit,
                    opts,
                },
        }) => {
            let _sp = ui::Spinner::start("读取评论…");
            ui::set_json(opts.json);
            ui::set_quiet(opts.quiet);
            let id = parse_id_or_url(&target)?;
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            let (hot, total) = ncm.song_comments(id, limit).await?;
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "id": id, "total": total, "hot_comments": hot
                    }))?
                );
                return Ok(0);
            }
            if hot.is_empty() {
                ui::info(&format!("歌曲 {id} 暂无热门评论（总评论 {total} 条）"));
                return Ok(0);
            }
            for (i, c) in hot.iter().take(limit as usize).enumerate() {
                let user = c["user"]["nickname"].as_str().unwrap_or("匿名");
                let liked = c["likedCount"].as_u64().unwrap_or(0);
                let time = c["time"].as_i64().unwrap_or(0);
                let date = if time > 0 {
                    fmt_unix_date(time / 1000)
                } else {
                    String::new()
                };
                let content = c["content"].as_str().unwrap_or("");
                println!(
                    "{}. {} {} 赞{}",
                    ui::accent(&(i + 1).to_string()),
                    ui::accent(user),
                    ui::dim(&date),
                    ui::dim(&liked.to_string())
                );
                println!("   {content}");
            }
            if !opts.quiet {
                ui::info(&format!(
                    "热门 {}/{total} 条 · 查看全部: ncm info comment {id} -n 20",
                    hot.len()
                ));
            }
            Ok(0)
        }
        Some(Commands::Version) => {
            println!("ncm {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        Some(Commands::Sign { web }) => {
            let _sp = ui::Spinner::start("签到中…");
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            let (uid, _) = ncm
                .whoami()
                .await?
                .context("登录态无效：ncm login --session/--cookie 保存登录后重试")?;
            let dtype = if web { 1 } else { 0 };
            let point = ncm.daily_signin(dtype).await?;
            let kind = if web { "网页端" } else { "移动端" };
            ui::ok(&format!("{kind}签到成功 uid={uid} +{point} 经验"));
            Ok(0)
        }
        Some(Commands::Info {
            action: InfoAction::Subs { types, limit, opts },
        }) => {
            let _sp = ui::Spinner::start("读取收藏的专辑 / 歌手…");
            ui::set_json(opts.json);
            ui::set_quiet(opts.quiet);
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            ncm.whoami()
                .await?
                .context("登录态无效：ncm login --session/--cookie 保存登录后重试")?;
            let want_album = types.iter().any(|t| t.eq_ignore_ascii_case("album"));
            let want_artist = types.iter().any(|t| t.eq_ignore_ascii_case("artist"));
            let (albums, artists) = tokio::try_join!(
                async {
                    if want_album {
                        ncm.album_subs(limit).await
                    } else {
                        Ok(vec![])
                    }
                },
                async {
                    if want_artist {
                        ncm.artist_subs(limit).await
                    } else {
                        Ok(vec![])
                    }
                },
            )?;
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "albums": albums, "artists": artists
                    }))?
                );
                return Ok(0);
            }
            if !albums.is_empty() {
                println!("{}", ui::accent("收藏的专辑"));
                let rows: Vec<Vec<String>> = albums
                    .iter()
                    .enumerate()
                    .map(|(i, a)| {
                        vec![
                            (i + 1).to_string(),
                            a["name"].as_str().unwrap_or("").to_string(),
                            a["artist"]["name"].as_str().unwrap_or("").to_string(),
                            a["size"].as_u64().unwrap_or(0).to_string(),
                            a["id"].as_u64().unwrap_or(0).to_string(),
                        ]
                    })
                    .collect();
                ui::table(&["#", "专辑名", "歌手", "曲数", "ID"], &rows);
                println!();
            }
            if !artists.is_empty() {
                println!("{}", ui::accent("收藏的歌手"));
                let rows: Vec<Vec<String>> = artists
                    .iter()
                    .enumerate()
                    .map(|(i, a)| {
                        vec![
                            (i + 1).to_string(),
                            a["name"].as_str().unwrap_or("").to_string(),
                            a["musicSize"].as_u64().unwrap_or(0).to_string(),
                            a["albumSize"].as_u64().unwrap_or(0).to_string(),
                            a["id"].as_u64().unwrap_or(0).to_string(),
                        ]
                    })
                    .collect();
                ui::table(&["#", "歌手名", "歌曲数", "专辑数", "ID"], &rows);
            }
            if albums.is_empty() && artists.is_empty() {
                ui::info("没有收藏的专辑/歌手");
            }
            Ok(0)
        }
        Some(Commands::Info {
            action:
                InfoAction::Mv {
                    id,
                    res,
                    play,
                    json,
                },
        }) => {
            let _sp = ui::Spinner::start("读取 MV 信息…");
            ui::set_json(json);
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            let detail = ncm.mv_detail(id).await?;
            let url_v = ncm.mv_url(id, res).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({"detail": detail, "url": url_v}))?
                );
                return Ok(0);
            }
            let name = detail["name"].as_str().unwrap_or("");
            let artist = detail["artistName"]
                .as_str()
                .or_else(|| detail["artists"][0]["name"].as_str())
                .unwrap_or("");
            let dur = detail["duration"].as_u64().unwrap_or(0);
            println!("{} - {} {}", ui::accent(name), artist, ui::dim(&hms(dur)));
            let url = url_v["url"].as_str().unwrap_or("");
            if url.is_empty() {
                ui::fail("该 MV 无可用播放地址（版权/地区限制）");
                return Ok(1);
            }
            if play {
                let (prog, extra) =
                    find_player(None).context("未找到 mpv/ffplay，可用 --json 拿地址手动播放")?;
                let status = tokio::process::Command::new(&prog)
                    .args(&extra)
                    .arg("--no-video=never")
                    .arg(url)
                    .status()
                    .await
                    .with_context(|| format!("启动播放器 {prog} 失败"))?;
                if !status.success() {
                    ui::fail("MV 播放器异常退出");
                    return Ok(1);
                }
            } else {
                println!("{}", ui::accent(url));
                if !ui::quiet() {
                    ui::info("播放: ncm info mv <ID> --play");
                }
            }
            Ok(0)
        }
        Some(Commands::Info {
            action:
                InfoAction::Cloud {
                    limit,
                    offset,
                    opts,
                },
        }) => {
            let _sp = ui::Spinner::start("读取云盘歌曲…");
            ui::set_json(opts.json);
            ui::set_quiet(opts.quiet);
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            ncm.whoami()
                .await?
                .context("登录态无效：ncm login --session/--cookie 保存登录后重试")?;
            let (songs, count) = ncm.cloud_songs(limit, offset).await?;
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({"count": count, "songs": songs}))?
                );
                return Ok(0);
            }
            if songs.is_empty() {
                ui::info("云盘为空");
                return Ok(0);
            }
            print_search_table(&songs);
            if !opts.quiet {
                ui::info(&format!(
                    "云盘 {}/{} 条 · 翻页: --offset {} · 下载: ncm download <ID>",
                    songs.len(),
                    count,
                    offset + limit
                ));
            }
            Ok(0)
        }
        Some(Commands::Playlist { action }) => {
            let _sp = ui::Spinner::start("歌单操作…");
            let action = action.unwrap_or(PlaylistAction::List {
                limit: 50,
                opts: ViewArgs {
                    json: false,
                    quiet: false,
                },
            });
            match action {
                PlaylistAction::List { limit, opts } => {
                    ui::set_json(opts.json);
                    ui::set_quiet(opts.quiet);
                    let ncm = Ncm::with_cookie(auth.as_deref())?;
                    let uid = ncm
                        .whoami()
                        .await?
                        .context("登录态无效：ncm login --session/--cookie 保存登录后重试")?
                        .0;
                    let mut lists = ncm.user_playlists(uid).await?;
                    if limit > 0 {
                        lists.truncate(limit as usize);
                    }
                    if opts.json {
                        let arr: Vec<Value> = lists
                            .iter()
                            .map(|p| {
                                json!({
                                    "id": p["id"],
                                    "name": p["name"],
                                    "track_count": p["trackCount"],
                                    "subscribed": p["subscribed"],
                                    "creator": p["creator"]["nickname"],
                                })
                            })
                            .collect();
                        println!("{}", serde_json::to_string_pretty(&Value::Array(arr))?);
                        return Ok(0);
                    }
                    let rows: Vec<Vec<String>> = lists
                        .iter()
                        .enumerate()
                        .map(|(i, p)| {
                            let mine = p["subscribed"].as_bool() == Some(false);
                            vec![
                                (i + 1).to_string(),
                                p["name"].as_str().unwrap_or("").to_string(),
                                p["trackCount"].as_u64().unwrap_or(0).to_string(),
                                if mine { "创建" } else { "收藏" }.to_string(),
                                p["id"].as_u64().unwrap_or(0).to_string(),
                            ]
                        })
                        .collect();
                    ui::table(&["#", "歌单名", "曲数", "来源", "ID"], &rows);
                    if !opts.quiet {
                        ui::info(
                            "浏览: ncm info playlist <ID>  ·  下载: ncm download list.<ID> -d 编号",
                        );
                    }
                    Ok(0)
                }
                _ => {
                    let ncm = Ncm::with_cookie(auth.as_deref())?;
                    let (uid, _) = ncm
                        .whoami()
                        .await?
                        .context("登录态无效：ncm login --session/--cookie 保存登录后重试")?;
                    match action {
                        PlaylistAction::Create { name } => {
                            if name.trim().is_empty() {
                                anyhow::bail!("歌单名不能为空");
                            }
                            let id = ncm.playlist_create(&name).await?;
                            ui::ok(&format!("已创建歌单「{name}」 id={id}"));
                            Ok(0)
                        }
                        PlaylistAction::Delete { target, force } => {
                            let lists = ncm.user_playlists(uid).await?;
                            let (id, name) = resolve_playlist(&lists, target.as_deref())?;
                            if name == "我喜欢的音乐" {
                                anyhow::bail!("不能删除「我喜欢的音乐」");
                            }
                            if !force
                                && !ui::confirm(
                                    &format!("确认删除歌单「{name}」（含全部歌曲）？"),
                                    false,
                                )
                            {
                                ui::info("已取消");
                                return Ok(1);
                            }
                            ncm.playlist_delete(id).await?;
                            ui::ok(&format!("已删除歌单「{name}」"));
                            Ok(0)
                        }
                        PlaylistAction::Rename { target, name } => {
                            let lists = ncm.user_playlists(uid).await?;
                            let (id, old) = resolve_playlist(&lists, target.as_deref())?;
                            ncm.playlist_rename(id, &name).await?;
                            ui::ok(&format!("「{old}」已改名为「{name}」"));
                            Ok(0)
                        }
                        PlaylistAction::Add { ids, playlist } => {
                            if ids.is_empty() {
                                anyhow::bail!("请至少指定一首歌曲 ID 或链接");
                            }
                            let lists = ncm.user_playlists(uid).await?;
                            let (pid, pname) = resolve_playlist(&lists, playlist.as_deref())?;
                            let mut track_ids = Vec::new();
                            for s in &ids {
                                track_ids.push(parse_id_or_url(s)?);
                            }
                            ncm.playlist_tracks_op("add", pid, &track_ids).await?;
                            ui::ok(&format!("已添加 {} 首到「{pname}」", track_ids.len()));
                            Ok(0)
                        }
                        PlaylistAction::Remove { ids, playlist } => {
                            if ids.is_empty() {
                                anyhow::bail!("请至少指定一首歌曲 ID");
                            }
                            let lists = ncm.user_playlists(uid).await?;
                            let (pid, pname) = resolve_playlist(&lists, playlist.as_deref())?;
                            ncm.playlist_tracks_op("del", pid, &ids).await?;
                            ui::ok(&format!("已从「{pname}」移除 {} 首", ids.len()));
                            Ok(0)
                        }
                        PlaylistAction::List { .. } => unreachable!("已在上方处理"),
                    }
                }
            }
        }
        Some(Commands::Like { ids, unlike }) => {
            if ids.is_empty() {
                anyhow::bail!("请至少指定一首歌曲 ID、链接或（--unlike 时）歌名关键词");
            }
            // 分拣：ID/链接直接收；名字仅 --unlike 支持（在红心歌单内模糊匹配）
            let mut track_ids: Vec<u64> = Vec::new();
            let mut names: Vec<String> = Vec::new();
            for s in &ids {
                // 链接必须是歌曲链接：专辑/歌单链接的 id 段是别的实体的 ID，
                // 误加会收藏成毫不相干的歌，入口直接拦
                require_song_url(s)?;
                match parse_id_or_url(s) {
                    Ok(id) => track_ids.push(id),
                    Err(_) => {
                        if !unlike {
                            anyhow::bail!("「{s}」不是歌曲 ID/链接；按歌名取消喜欢请加 --unlike");
                        }
                        names.push(s.clone());
                    }
                }
            }
            let _sp = ui::Spinner::start("读取「我喜欢的音乐」…");
            let ncm = Ncm::with_cookie(auth.as_deref())?;
            let (uid, _) = ncm
                .whoami()
                .await?
                .context("登录态无效：ncm login --session/--cookie 保存登录后重试")?;
            let lists = ncm.user_playlists(uid).await?;
            let (pid, _) = resolve_playlist(&lists, None)
                .context("账号下未找到「我喜欢的音乐」歌单（红心歌单），请先在网页端创建")?;
            if !names.is_empty() {
                let (tracks, _) = ncm.playlist(pid, 0).await?; // 按名删需全量匹配，不下沉
                drop(_sp); // 匹配完成先停，进入交互/删除前不再转
                for name in &names {
                    let q = name.to_lowercase();
                    let hits: Vec<(u64, String)> = tracks
                        .iter()
                        .filter_map(|t| {
                            let title = t["name"].as_str()?;
                            if !title.to_lowercase().contains(&q) {
                                return None;
                            }
                            let id = t["id"].as_u64()?;
                            let artists: Vec<&str> = t["ar"]
                                .as_array()
                                .map(|a| {
                                    a.iter()
                                        .filter_map(|x| x["name"].as_str())
                                        .collect::<Vec<_>>()
                                })
                                .unwrap_or_default();
                            Some((id, format!("{title} - {}", artists.join("/"))))
                        })
                        .collect();
                    match hits.len() {
                        0 => ui::skip(&format!("红心歌单无名称含「{name}」的歌曲")),
                        1 => {
                            ui::info(&format!("匹配 1 首：{}", hits[0].1));
                            track_ids.push(hits[0].0);
                        }
                        _ => {
                            println!();
                            ui::table(
                                &["#", "曲目"],
                                &hits
                                    .iter()
                                    .enumerate()
                                    .map(|(i, (_, label))| vec![(i + 1).to_string(), label.clone()])
                                    .collect::<Vec<_>>(),
                            );
                            if !ui::is_tty() {
                                anyhow::bail!(
                                    "「{name}」匹配到 {} 首，非交互环境无法选择，请改用歌曲 ID",
                                    hits.len()
                                );
                            }
                            print!("  输入要取消喜欢的编号（如 1,3 / 1-2 / all，回车跳过）: ");
                            let _ = std::io::Write::flush(&mut std::io::stdout());
                            let mut line = String::new();
                            if std::io::stdin().read_line(&mut line).is_err()
                                || line.trim().is_empty()
                            {
                                ui::info(&format!("已跳过「{name}」"));
                                continue;
                            }
                            for tok in line.trim().split([',', ' ']) {
                                let t = tok.trim();
                                if t.is_empty() {
                                    continue;
                                }
                                if t.eq_ignore_ascii_case("all") {
                                    track_ids.extend(hits.iter().map(|(id, _)| *id));
                                    continue;
                                }
                                let (lo, hi) = match t.split_once('-') {
                                    Some((a, b)) => (
                                        a.parse::<usize>().unwrap_or(0),
                                        b.parse::<usize>().unwrap_or(hits.len()),
                                    ),
                                    None => {
                                        let v = t.parse::<usize>().unwrap_or(0);
                                        (v, v)
                                    }
                                };
                                if lo < 1 || hi > hits.len() || lo > hi {
                                    ui::fail(&format!("无效编号：{t}（共 {} 条）", hits.len()));
                                    continue;
                                }
                                track_ids.extend(hits[lo - 1..=hi - 1].iter().map(|(id, _)| *id));
                            }
                        }
                    }
                }
            }
            track_ids.sort_unstable();
            track_ids.dedup();
            if track_ids.is_empty() {
                anyhow::bail!("没有可操作的歌曲（检查 ID / 名称匹配结果）");
            }
            let op = if unlike { "del" } else { "add" };
            // 收藏前反查 ID 确为歌曲并取出歌名：拿专辑/歌单/MV 的 ID 来加，
            // 服务端不会报错却会收藏成毫不相干的歌——早失败 + 显示实际歌名当场核对
            let mut label_of: std::collections::HashMap<u64, String> =
                std::collections::HashMap::new();
            if op == "add" {
                let details = ncm.song_detail(&track_ids).await?;
                for s in &details {
                    if let Some(id) = s["id"].as_u64() {
                        label_of.insert(
                            id,
                            format!("{} - {}", s["name"].as_str().unwrap_or(""), first_artist(s)),
                        );
                    }
                }
                let bad: Vec<String> = track_ids
                    .iter()
                    .filter(|id| !label_of.contains_key(id))
                    .map(|id| id.to_string())
                    .collect();
                if !bad.is_empty() {
                    anyhow::bail!(
                        "以下 ID 不是歌曲（可能是专辑/歌单/MV/用户的 ID）：{}",
                        bad.join(", ")
                    );
                }
            }
            let res = ncm.playlist_tracks_op(op, pid, &track_ids).await;
            if let Err(ref e) = res {
                // 歌已在红心歌单：语义已达成，不当失败
                if op == "add" && Ncm::is_duplicate_track_err(e) {
                    ui::skip(&format!("{} 首已喜欢，无需重复操作", track_ids.len()));
                    return Ok(0);
                }
            }
            res?;
            let msg = if unlike {
                format!("从「我喜欢的音乐」取消喜欢 {} 首", track_ids.len())
            } else if let Some(first) = label_of.get(&track_ids[0]) {
                // 显示实际反查到的歌名，便于当场核对是否加对
                // （track_ids 已按 id 排序，"首首"是排序首——如实写"如"）
                if track_ids.len() == 1 {
                    format!("喜欢「{first}」到「我喜欢的音乐」")
                } else {
                    format!(
                        "喜欢 {} 首到「我喜欢的音乐」（如：{first}）",
                        track_ids.len()
                    )
                }
            } else {
                format!("喜欢 {} 首到「我喜欢的音乐」", track_ids.len())
            };
            ui::ok(&msg);
            Ok(0)
        }
        // Login/Config 已在 match 前分流处理（不依赖全局凭据解析，便于自举修复），
        // 走到这里说明分流逻辑遗漏，属不可达分支
        Some(Commands::Login { .. }) | Some(Commands::Config { .. }) => {
            unreachable!("Login/Config 已在 match 前分流处理");
        }
        // 无子命令（纯 flags 或空参数）：打印帮助
        None => {
            Cli::command().print_help()?;
            Ok(0)
        }
    }
}

use clap::CommandFactory;

/// 分批续播的待入队项：本地文件直接 append，在线地址在 append 时重新取址
///（网易直链有时效，预取过期会 403）
struct PendingItem {
    label: String,
    src: PlaySrc,
    track: Track,
}

/// 播放来源：本地文件（--save 下载所得）或在线地址
/// 播放取址槽位：(曲目标签, (播放源, 来源名, 码率) 或失败原因)
type Slot = (String, Result<(PlaySrc, String, u64), String>);

#[derive(Clone)]
enum PlaySrc {
    File(PathBuf),
    Url(String),
}

impl PlaySrc {
    fn loc(&self) -> String {
        match self {
            PlaySrc::File(p) => p.display().to_string(),
            PlaySrc::Url(u) => u.clone(),
        }
    }
}

/// 并发批量取播放地址；返回与输入等长的 Ok(url, br, source) / Err(原因)
/// 信号量限 8 并发：无上限 join_all 会瞬间打满接口触发风控
async fn fetch_urls(
    ncm: &Ncm,
    vip: Option<&Ncm>,
    tracks: &[Track],
    quality: &str,
) -> Vec<Result<(String, u64, String), String>> {
    use futures_util::future::join_all;
    let wanted_flac = matches!(quality, "lossless" | "hires");
    // 并发 16（m1196 取址提速）：IO 型网络等待，8→16 缩短全量取址尾部拖尾
    // （首首开播后启动批只剩 1 首，此处主要惠及非 batching 全量取址场景）
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(16));
    let sem = &sem;
    join_all(tracks.iter().map(|t| async move {
        let _permit = sem.acquire().await.expect("信号量未关闭");
        let (row, source, reason, _) =
            fetch_row(ncm, vip, t.id, quality, true, wanted_flac, true).await;
        let row = row.ok_or(reason)?;
        let url = row["url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .map(String::from)
            .ok_or_else(|| "没有可播放的地址".to_string())?;
        Ok((url, row["br"].as_u64().unwrap_or(0), source))
    }))
    .await
}

/// 并发预取 LRC 歌词（data.lrc.lyric → 时间轴）；失败/空返回 None。
/// 每首 4s 超时：单首接口卡住不能拖住整个开播链（歌词是锦上添花，慢就先空着）
async fn fetch_lyrics(ncm: &Ncm, ids: &[u64]) -> Vec<Option<Vec<(f64, String)>>> {
    use futures_util::future::join_all;
    // 信号量限 16（m1217 内存审计 111：join_all 无上限 → 千首千连接
    // 瞬时数十 MB 峰值；与 fetch_urls 同限，歌词是 IO 型等待不吃 CPU）
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(16));
    let sem = &sem;
    join_all(ids.iter().map(|&id| async move {
        let _permit = sem.acquire().await.expect("信号量未关闭");
        let v = tokio::time::timeout(std::time::Duration::from_secs(4), ncm.lyric(id))
            .await
            .ok()?
            .ok()?;
        let lines = lrc::timeline_from_lyric(&v);
        (!lines.is_empty()).then_some(lines)
    }))
    .await
}

/// 快捷下载：播放中按 <key> 触发，独立任务下载当前曲（song_detail 补全元数据
/// 后复用 download 下载管线；质量同 play 参数，目录取 -o / config download-dir）
#[cfg(unix)]
async fn quick_download(ncm: Ncm, id: u64, label: String, out_dir: PathBuf, quality: String) {
    // 不再清 overlay 底行：输出经 ui sink 分流（C4），歌词栏不被打断
    ui::step(&format!("快捷下载 · {label}"));
    let songs = match ncm.song_detail(&[id]).await {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => {
            ui::fail(&format!("快捷下载 · {label} · 歌曲详情为空"));
            return;
        }
        Err(e) => {
            ui::fail(&format!("快捷下载 · {label} · 获取详情失败：{e}"));
            return;
        }
    };
    let opts = DownloadArgs {
        limit: 0,
        output: Some(out_dir),
        lrc_dir: Vec::new(),
        lrcs: LRC_DEFAULT.to_string(),
        no_lrc: false,
        only_lrc: false,
        quality: Some(quality),
        quiet: false,
        dry_run: false,
        template: "{artists} - {track}".to_string(),
        skip_existing: true,
        allow_trial: false,
        artist: false,
        json: false,
        download: None,
        jobs: Some(1),
        yes: false,
        m3u: None,
    };
    if let Err(e) = download_songs(&ncm, songs, vec![format!("快捷下载 · {label}")], opts).await
    {
        ui::fail(&format!("快捷下载 · {label} · 下载失败：{e:#}"));
    }
}

/// 消费按键瞬间锁定的快捷请求队列：下载独立 spawn（互不阻塞）；
/// 收藏合并为**单任务顺序执行**——并发写同一歌单会丢曲/顺序错乱，
/// 且红心歌单 id 复用共享状态（未就绪才自查一次），免 N 次重复 whoami+列表请求
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn dispatch_quick_reqs(
    dl_ncm: &Ncm,
    dl_dir: &std::path::Path,
    quality: &str,
    quick: &std::sync::Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    liked: &player::SharedLiked,
) {
    // 清已结束任务句柄（m1217 内存审计 111 B1：此 Vec 只 push，长跑数千
    // JoinHandle 堆积；is_finished 的已结束句柄立即释放，retain 成本 O(n)）
    quick
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|h| !h.is_finished());
    let reqs: Vec<(player::Quick, u64, String)> = {
        let mut g = player::QUICK_REQS.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *g)
    };
    if reqs.is_empty() {
        return;
    }
    let mut seen_req: std::collections::HashSet<(player::Quick, u64)> =
        std::collections::HashSet::new();
    // (曲 id, 标签, 是否取消)：add/del 合并为单任务顺序执行，防并发写同一歌单丢曲
    let mut like_batch: Vec<(u64, String, bool)> = Vec::new();
    for (kind, id, label) in reqs {
        if !seen_req.insert((kind, id)) {
            continue; // 同曲同操作重复按下合并为一次（d/l/u 各自独立）
        }
        match kind {
            player::Quick::Download => {
                let h = tokio::spawn(quick_download(
                    dl_ncm.clone(),
                    id,
                    label,
                    dl_dir.to_path_buf(),
                    quality.to_string(),
                ));
                quick.lock().unwrap_or_else(|e| e.into_inner()).push(h);
            }
            player::Quick::Like => {
                // 红心集合已加载且该曲已在：直接提示，免 API 往返
                if liked
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .ids
                    .contains(&id)
                {
                    crate::player::progress_done(); // 旁路：清按键瞬间的进度动画
                    crate::player::toast(&format!("◌ 「{label}」已喜欢过"));
                    continue;
                }
                like_batch.push((id, label, false));
            }
            player::Quick::Unlike => {
                // 红心集合已加载且该曲不在：直接提示，免 API 往返
                if !liked
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .ids
                    .contains(&id)
                {
                    crate::player::progress_done(); // 旁路：清按键瞬间的进度动画
                    crate::player::toast(&format!("◌ 「{label}」未收藏"));
                    continue;
                }
                like_batch.push((id, label, true));
            }
            player::Quick::Trash => {
                // 踩/减少推荐：调私人FM反馈接口，成功后 toast（异步，不阻塞键读）
                // 入 quick 集合：退出时与下载/收藏一同限时 join，防进程退出掐断 API 调用
                let ncm = dl_ncm.clone();
                let msg = format!("▼ 「{label}」已踩 · 少推同类");
                let h = tokio::spawn(async move {
                    match ncm.fm_trash(id).await {
                        Ok(()) => crate::player::toast(&msg),
                        Err(e) => crate::player::toast(&format!("× 踩失败: {e:#}")),
                    }
                });
                quick.lock().unwrap_or_else(|e| e.into_inner()).push(h);
            }
        }
    }
    if like_batch.is_empty() {
        return;
    }
    let like_ncm = dl_ncm.clone();
    let liked = liked.clone();
    let h = tokio::spawn(async move {
        // 进度动画守卫（m1198）：本任务所有退出路径（pid 取失败提前 return、
        // 批量/逐首成功、失败）Drop 时自动清按键瞬间的 braille 进度提示
        let _pg = player::ProgressGuard;
        // 红心歌单 id：优先复用共享状态；未就绪则自查一次并写回
        let mut pid = liked.read().unwrap_or_else(|e| e.into_inner()).red_pid;
        if pid.is_none() {
            let fetched: anyhow::Result<u64> = async {
                let (uid, _) = like_ncm
                    .whoami()
                    .await?
                    .context("未登录：ncm login 保存登录后重试")?;
                let lists = like_ncm.user_playlists(uid).await?;
                let (p, _) =
                    resolve_playlist(&lists, None).context("未找到「我喜欢的音乐」歌单")?;
                Ok(p)
            }
            .await;
            match fetched {
                Ok(p) => {
                    pid = Some(p);
                    liked.write().unwrap_or_else(|e| e.into_inner()).red_pid = Some(p);
                }
                Err(e) => {
                    crate::player::toast(&format!("× 收藏状态未就绪：{e:#}"));
                    return;
                }
            }
        }
        let Some(pid) = pid else { return };
        // ≤3 首逐首提交（每首即时 toast、dup/gone 语义精确）；大批量按 op 分组
        // 一次提交（API trackIds 本就收数组），整组失败记日志后回退逐首——正确性优先
        let mut done: std::collections::HashSet<u64> = std::collections::HashSet::new();
        if like_batch.len() > 3 {
            for unlike in [false, true] {
                let grp: Vec<&(u64, String, bool)> =
                    like_batch.iter().filter(|t| t.2 == unlike).collect();
                if grp.is_empty() {
                    continue;
                }
                let ids: Vec<u64> = grp.iter().map(|t| t.0).collect();
                let n = grp.len();
                let op = if unlike { "del" } else { "add" };
                match like_ncm.playlist_tracks_op(op, pid, &ids).await {
                    Ok(()) => {
                        for (id, label, _) in &grp {
                            let mut g = liked.write().unwrap_or_else(|e| e.into_inner());
                            if unlike {
                                g.ids.remove(id);
                            } else {
                                g.ids.insert(*id);
                            }
                            drop(g);
                            like_log(if unlike { "unlike" } else { "like" }, *id, label, "ok");
                        }
                        crate::player::toast(&format!(
                            "{} {n} 首",
                            if unlike {
                                "✓ 已取消收藏"
                            } else {
                                "✓ 已喜欢"
                            }
                        ));
                        done.extend(grp.iter().map(|t| t.0));
                    }
                    Err(e) => {
                        // 整组失败（网络抖动/服务端拒/含状态漂移项）：回退逐首，
                        // per-id 的 dup/gone/失败语义由下方逐首循环完整保留
                        log::warn("like", &format!("批量 {op} {n} 首失败，回退逐首：{e:#}"));
                    }
                }
            }
        }
        // 顺序逐首 add/del，每首即时 toast；一首失败不中断后续
        //（批量已成功的 id 由 done 跳过）
        // like/unlike 本地操作日志：服务端可能在 code 200 后置移除（版权/风控），
        // 留痕便于对账；追加 <config>/like.log（epoch秒\t操作\tid\t歌名\t结果），写失败静默
        fn like_log(op: &str, id: u64, label: &str, result: &str) {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let line = format!("{secs}\t{op}\t{id}\t{label}\t{result}\n");
            let path = crate::session::config_dir().join("like.log");
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                use std::io::Write;
                let _ = f.write_all(line.as_bytes());
            }
        }
        for (id, label, unlike) in like_batch {
            if done.contains(&id) {
                continue; // 批量路径已成功提交
            }
            let op = if unlike { "del" } else { "add" };
            match like_ncm
                .playlist_tracks_op(op, pid, std::slice::from_ref(&id))
                .await
            {
                Ok(()) => {
                    let mut g = liked.write().unwrap_or_else(|e| e.into_inner());
                    if unlike {
                        g.ids.remove(&id);
                        like_log("unlike", id, &label, "ok");
                        crate::player::toast(&format!("✓ 已取消收藏「{label}」"));
                    } else {
                        g.ids.insert(id);
                        like_log("like", id, &label, "ok");
                        crate::player::toast(&format!("✓ 已喜欢「{label}」"));
                    }
                }
                Err(e) if unlike => {
                    // del 失败多因不在歌单（集合判定与服务端不一致）：语义已达成
                    liked
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .ids
                        .remove(&id);
                    like_log("unlike", id, &label, "gone");
                    crate::player::toast(&format!("◌ 「{label}」已不在歌单（{e:#}）"));
                }
                Err(e) if Ncm::is_duplicate_track_err(&e) => {
                    // 歌已在红心歌单：语义已达成，提示而非报错
                    liked
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .ids
                        .insert(id);
                    like_log("like", id, &label, "dup");
                    crate::player::toast(&format!("◌ 「{label}」已喜欢过"));
                }
                Err(e) => {
                    let what = if unlike { "取消收藏" } else { "喜欢" };
                    like_log(
                        if unlike { "unlike" } else { "like" },
                        id,
                        &label,
                        &format!("fail: {e:#}"),
                    );
                    crate::player::toast(&format!("× {what}失败「{label}」：{e:#}"));
                }
            }
        }
    });
    quick.lock().unwrap_or_else(|e| e.into_inner()).push(h);
}

/// 单槽位直链保鲜结果（回退跳转 / 暂停刷新 / 回退预热共用）
#[cfg(unix)]
enum RefreshResult {
    Replaced,
    Same,
    Failed,
    Unsupported,
    /// insert 后 playlist-remove 重验失败且重试无效：mpv 残留一项旧 URL，
    /// 此后 mpv 索引比 ncm 队列永久 +1（显示名错位根因），需 guard 对账修复
    Desync,
}

/// 集合差分类（对账 v2）：mpv files 与内部 expect 的多重集合差，O(n) HashMap。
/// 总是可判定（无 Err）——旧两指针以「URL 文本全等」逐位比对，URL 每次刷新都变，
/// 差异被误判成残影/缺项（没错却换）或归类失败（unclass 静默放行/误报），已废除。
/// phantoms = files 多出项（按 mpv 出现位置）；missing = expect 缺项（按期望位置）。
/// 重复 URL 用计数正确处理；顺序错位但 count 相等时输出为空——guard 结构操作
///（insert/remove/add）必然改 count，纯换序不会自发产生，count 守门即结构守门，
/// 差为空 = 信任对齐（宁不修不乱，与旧 Err 放行同边界但不再误报）。
fn playlist_set_diff(files: &[String], expect: &[String]) -> (Vec<usize>, Vec<usize>) {
    let mut phantoms: Vec<usize> = Vec::new();
    let mut want: std::collections::HashMap<&str, i64> = std::collections::HashMap::new();
    for e in expect {
        *want.entry(e.as_str()).or_insert(0) += 1;
    }
    for (i, f) in files.iter().enumerate() {
        match want.get_mut(f.as_str()) {
            Some(c) if *c > 0 => *c -= 1,
            _ => phantoms.push(i),
        }
    }
    let mut missing: Vec<usize> = Vec::new();
    let mut have: std::collections::HashMap<&str, i64> = std::collections::HashMap::new();
    for f in files {
        *have.entry(f.as_str()).or_insert(0) += 1;
    }
    for (j, e) in expect.iter().enumerate() {
        match have.get_mut(e.as_str()) {
            Some(c) if *c > 0 => *c -= 1,
            _ => missing.push(j),
        }
    }
    (phantoms, missing)
}

/// 刷新单个队列槽位的在线直链（insert-at 原位替换，索引保持对齐）；
/// 本地文件 Same、取不到新链或 IPC 失败 Failed、旧 mpv 不支持 insert-at Unsupported、
/// remove 后 count 复验失败（残影项致索引漂移）Desync——后两者由调用方短路后续换链
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
async fn refresh_entry(
    sock: &std::path::Path,
    ncm: &Ncm,
    vip_ncm: Option<&Ncm>,
    quality: &str,
    wanted_flac: bool,
    srcs: &std::sync::Arc<std::sync::RwLock<Vec<PlaySrc>>>,
    req_id: &mut u64,
    id: u64,
    abs: usize,
    old: &PlaySrc,
    count: u64,
    fetched_at: &std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<u64, std::time::Instant>>,
    >,
) -> RefreshResult {
    let PlaySrc::Url(old_url) = old else {
        return RefreshResult::Same; // 本地文件无过期问题
    };
    // TTL：5 分钟内取过址直接跳过——链接 ~10min 才过期，60s 窗口重刷
    // 同一曲 10-40 次约 90% 是浪费（暂停长队列更是一轮 Θ(n) 串行取址饱和）。
    // 共享 map（120）：按键线程 link_fresh 读同一份判 < > 直跳还是走 Goto
    if fetched_at
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(300))
    {
        return RefreshResult::Same;
    }
    // 取新链 6s 总超时：官方 API/第三方挂起时不再冻结 guard（回退跳转、
    // 暂停保鲜、续喂都被这一步拖死过），超时用旧链继续（跳转仍要发生）
    let Ok(fetched) = tokio::time::timeout(
        std::time::Duration::from_secs(6),
        fetch_row(ncm, vip_ncm, id, quality, true, wanted_flac, true),
    )
    .await
    else {
        return RefreshResult::Failed;
    };
    let (row, _, _, _) = fetched;
    let Some(new_url) = row
        .as_ref()
        .and_then(|r| r["url"].as_str())
        .filter(|u| !u.is_empty() && *u != old_url)
        .map(String::from)
    else {
        return RefreshResult::Failed;
    };
    // insert-at：新项插 abs 把旧项挤到 abs+1；以 playlist-count 是否 +1 验证
    // 插入成功，成功才删旧项（旧 mpv 拒绝该子命令时 count 不变，跳过防错位）
    let ins = serde_json::json!({"command": ["loadfile", new_url, "insert-at", abs]}).to_string();
    if player::ipc_send(sock, &ins).await.is_err() {
        return RefreshResult::Failed; // socket 断了，mpv 即将退出
    }
    // mpv 单线程异步执行、ipc_send 不读响应：立即复读可能读到中间态，
    // 0.41 实测 insert-at 成功却误判 Unsupported/Desync 的根因——等命令落地
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    *req_id += 1;
    let new_count = player::ipc_get(sock, "playlist-count", *req_id)
        .await
        .and_then(|v| v.as_u64());
    if new_count != Some(count + 1) {
        return RefreshResult::Unsupported;
    }
    // 删被挤到 abs+1 的旧项：发送后重读 playlist-count 验证（期望回到原 count），
    // 失败重试一次；仍不符则不写 srcs 直接返回 Desync——残影项会让 mpv 索引
    // 比队列永久 +1（后续显示名整体错位），交给 guard 对账修复，勿半更新制造新错位
    let rm = serde_json::json!({"command": ["playlist-remove", (abs + 1)]}).to_string();
    *req_id += 1;
    let _ = player::ipc_send(sock, &rm).await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await; // 同上：等 remove 落地
    let after = player::ipc_get(sock, "playlist-count", *req_id)
        .await
        .and_then(|v| v.as_u64());
    if after != Some(count) {
        *req_id += 1; // 一次可能是瞬时 IPC 失败，重试并复验
        let _ = player::ipc_send(sock, &rm).await;
        tokio::time::sleep(std::time::Duration::from_millis(30)).await; // 同上
        let after2 = player::ipc_get(sock, "playlist-count", *req_id)
            .await
            .and_then(|v| v.as_u64());
        if after2 != Some(count) {
            return RefreshResult::Desync;
        }
    }
    if let Some(slot) = srcs.write().unwrap_or_else(|e| e.into_inner()).get_mut(abs) {
        *slot = PlaySrc::Url(new_url);
    }
    fetched_at
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, std::time::Instant::now()); // 换链成功记时间戳，TTL 内免重取
    RefreshResult::Replaced
}

/// 播放守护：队尾将尽时把 pending 续入 mpv（在线地址现取防过期），pending
/// 耗尽且开启漫游时拉私人FM补充；歌词容器与播放列表索引对齐；
/// 消费快捷下载按键请求（<key> 下载当前曲，用 download 板块凭据）；
/// respawn/重试前按当前播放状态重建 mpv 三属性参数（106-B3）：
/// 剔除启动时固化的 `--shuffle=/--loop-playlist=/--loop-file=`，按 state 重推。
/// 纯函数便于单测；仅 is_mpv 调用（三属性只对 mpv 注入）。
fn apply_state_to_args(args: &mut Vec<String>, state: player::PlayState) {
    args.retain(|a| {
        !(a.starts_with("--shuffle=")
            || a.starts_with("--loop-playlist=")
            || a.starts_with("--loop-file="))
    });
    for (k, v) in state.props() {
        args.push(format!("--{k}={v}"));
    }
}

/// 暂停时周期性重取已入队 URL 并经 IPC 替换（防网易直链 ~10min 过期）；
/// 每轮把观测到的 playlist-pos 写入 last_played（异常退出重试续播用）；
/// mpv 退出（IPC 连不上连续 3 次）静默结束
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
async fn guard_loop(
    sock: std::path::PathBuf,
    ncm: Ncm,
    vip_ncm: Option<Ncm>,
    tracks: Option<std::sync::Arc<std::sync::RwLock<Vec<player::LyricTrack>>>>,
    quality: String,
    pending: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<PendingItem>>>,
    heart_stash: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<PendingItem>>>,
    roam: bool,
    fed: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    queue: std::sync::Arc<std::sync::RwLock<Vec<(u64, String, u64)>>>,
    srcs: std::sync::Arc<std::sync::RwLock<Vec<PlaySrc>>>,
    last_played: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    dl_ncm: Ncm,
    dl_dir: PathBuf,
    quick: std::sync::Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    liked: player::SharedLiked,
    nav: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<player::NavCmd>>>,
    // 直链取址时间戳共享表（120）：refresh_entry TTL 判据 + 按键线程 < > 新鲜度
    // 判据同源——不新鲜的目标经 Goto 刷链再跳，防回退播过期链 403
    fetched: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<u64, std::time::Instant>>>,
    play_limit: usize, // -n 封顶总播放：0=不封顶（心动/漫游无限流），>0=达量停
) {
    let wanted_flac = matches!(quality.as_str(), "lossless" | "hires");
    let mut req_id: u64 = 9000;
    let mut fails: u32 = 0; // 启动期 socket 未就绪的容忍计数
                            // 会话内已入队曲 id：FM 批次跨次拉取会重复回推已播曲，入队前去重
    let mut seen: std::collections::HashSet<u64> = queue
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(id, _, _)| *id)
        .collect();
    // 入队即取过址：已入队曲全量记取址时间戳（120）——开播初期 < > 目标
    // fresh 直跳，不再因 map 空走 Goto 撞首轮重活（34s+，m1191①修过的痛点）；
    // TTL 从 guard 启动算（与入队取址时刻误差秒级，300s 内安全）；or_insert
    // 不覆盖后续 refresh_entry 写入的精确时间戳
    {
        let ids: Vec<u64> = queue
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(id, _, _)| *id)
            .collect();
        let mut f = fetched.lock().unwrap_or_else(|e| e.into_inner());
        for id in ids {
            f.entry(id).or_insert_with(std::time::Instant::now);
        }
    }
    seen.extend(
        pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|p| p.track.id),
    );
    // 心动暂存的原列表（启动即移入，106-B1）：其 id 同样防重入
    seen.extend(
        heart_stash
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|p| p.track.id),
    );
    let mut dup_streak: u32 = 0; // 连续整批重复计数（防服务端只回同一批时卡死）
    let mut last_refresh = tokio::time::Instant::now() - std::time::Duration::from_secs(60);
    let mut last_back = tokio::time::Instant::now(); // 播放中前 3 首回退预热计时
    let mut refresh_supported = true; // mpv 不支持 insert-at 时关闭暂停刷新（提示一次）
                                      // 曲 id → 最近取址时刻：已提升为 guard 参数 fetched（共享，
                                      // 120——按键线程 link_fresh 同源读取判 < > 直跳/Goto）
    let mut desynced = false; // 队列漂移（count 不等/修复失败）：短路换链与保鲜，对齐即清
    let mut repair_fails: u32 = 0; // 连续修复失败计数：>5 转静默（保自愈重试不刷屏）
    let mut last_repair_at = tokio::time::Instant::now() - std::time::Duration::from_secs(60); // 上次修复尝试时刻：失败态指数退避基准
    let mut last_detail: (usize, usize) = (usize::MAX, usize::MAX); // 上次详情日志的 (n_del,n_add)：形状不变不重打（A P1-4）
    let mut was_aligned = true; // 上轮对齐态：漂移提示只在状态迁移时报一次
    let mut last_sample_at = tokio::time::Instant::now(); // 上次等长抽检时刻（#20）：启动 60s 后才首抽，防 srcs 未填满误报
    let mut last_logged_pos: i64 = -2; // 上次入日志的 pos（-2=哨兵）：pos 变化=切曲事件
    let mut started: usize = 0; // 累计开始播放曲数（含回卷重播；106-B7 达量即停判据）
                                // insert-at 能力判定：发送成功但复读长度零变化连续 3 次 = mpv 无此子命令
                                //（0.37 回 invalid parameter 且 ipc_send 不读响应，旧版会无限重试刷屏）
    let mut insert_no_effect: u32 = 0;
    let mut insert_unsupported = false; // 判定后停止对账重试（refresh_supported 同步关闭保鲜）
    let mut last_halted_log = tokio::time::Instant::now(); // halted 状态行 60s 去抖
    loop {
        // 2s 常规轮询；nav push 唤醒立即消费（否则反馈秒出、切曲等 2~4s）
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
            _ = player::NAV_NOTIFY.notified() => {}
        }
        // 先消费快捷请求：不依赖 mpv 状态——空闲(pos=-1)/IPC 瞬时失败/即将退出
        // 时按键意图也照常完成（在状态门之前，否则会被 continue 跳过静默丢失）
        dispatch_quick_reqs(&dl_ncm, &dl_dir, &quality, &quick, &liked);
        // 查询失败 = mpv 未就绪或已退出（连续 3 次才认定退出）
        // 注意：仅 ipc 调用 Err 计失败；pos=-1 是 mpv 空闲/空队列的合法值，不当断连
        // pos/count/pause 同连接批量查询：原每轮 3 条独立连接 → 1 条（省 2/3 连接往返，A P1-3）
        let batch_id = req_id;
        req_id += 3;
        let mut q = player::ipc_get_many(
            &sock,
            &["playlist-pos", "playlist-count", "pause"],
            batch_id,
        )
        .await;
        let (Some(pos_v), Some(count_v)) = (q[0].take(), q[1].take()) else {
            fails += 1;
            if fails >= 3 {
                // mpv 已退出：补消费退出窗口内的按键（任务不依赖 mpv，join 收尾等到）
                log::info("guard", "连续 3 次 IPC 无响应，guard 退出（mpv 已退出）");
                dispatch_quick_reqs(&dl_ncm, &dl_dir, &quality, &quick, &liked);
                return;
            }
            if fails == 1 {
                log::warn("guard", "pos/count 拉取失败（mpv 未就绪或抖动）");
            }
            continue;
        };
        fails = 0;
        // pause 并入顶部批量查询（原 4636 处独立连接已删）：语义不变——失败按未暂停
        let paused = q[2].as_ref().and_then(|v| v.as_bool()).unwrap_or(false);
        let Some(pos) = pos_v.as_i64().filter(|&p| p >= 0).map(|p| p as u64) else {
            continue; // 队列空/空闲：mpv 还活着，等下轮
        };
        last_played.store(pos as usize, std::sync::atomic::Ordering::Relaxed);
        let mut count = count_v.as_u64().unwrap_or(0);
        // pos 变化 = 切曲事件（大规模播放测试看切曲序列/索引漂移的直接证据）
        if pos as i64 != last_logged_pos {
            last_logged_pos = pos as i64;
            log::info("guard", &format!("pos → {pos}（count={count}）"));
            // 歌真正切过去：切曲反馈（◀ 回退/▶ 下一曲）此刻淡出（m0133）
            player::feedback_clear_hold();
            // 106-B7 达量即停（拍板）：本曲是第 started 首——第 n+1 首开始时
            // 前 n 首已完整播过，发 quit 走既有优雅收尾；USER_QUIT 置位防
            // respawn 重试（q 键同语义）。非回卷模式 mpv 播完自然退，不触发。
            started += 1;
            if play_limit > 0 && started > play_limit {
                log::info(
                    "guard",
                    &format!("达量 -n {play_limit}：已开始第 {started} 首，退出"),
                );
                player::USER_QUIT.store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = player::ipc_send(&sock, r#"{"command":["quit"]}"#).await;
                continue; // 等 mpv 退出走既有收尾，本轮重活免跑
            }
        }
        // 导航轮标记：消费到跳转/洗牌请求时置位——本轮跳过对账/保鲜等重活，
        // 自唤醒下轮拿新鲜 pos（navs 前移到对账之前是切曲延迟的主修，m1191）
        let mut navigated = false;
        // 洗牌请求消费（< > 直跳已挪按键线程，m1191——Goto 变体随之删除；
        // navs 前移到对账/保鲜之前，洗牌轮同样跳过重活立即自唤醒）
        let navs: Vec<player::NavCmd> = {
            let mut g = nav.lock().unwrap_or_else(|e| e.into_inner());
            g.drain(..).collect()
        };
        for cmd in navs {
            match cmd {
                player::NavCmd::Goto(abs) => {
                    // 120：目标链不新鲜（按键线程 link_fresh miss）时先刷再跳——
                    // m1191 删 Goto 后窗口外目标（回卷跨端/连按退远/保鲜轮拖延）
                    // 播旧链 403 且单曲 403 无重试。按键侧已按 TTL 精确判过，
                    // 走到这里的都刷：TTL 命中/本地文件 refresh_entry 快速返回
                    let cur = pos as usize;
                    log::info("nav", &format!("goto {abs}（当前 {cur}，刷链后定位）"));
                    let (id, old) = {
                        let q = queue.read().unwrap_or_else(|e| e.into_inner());
                        let s = srcs.read().unwrap_or_else(|e| e.into_inner());
                        match q.get(abs).zip(s.get(abs)) {
                            Some(((id, _, _), sc)) => (*id, sc.clone()),
                            None => continue, // 索引失步：对账下轮校准
                        }
                    };
                    if !desynced {
                        match refresh_entry(
                            &sock,
                            &ncm,
                            vip_ncm.as_ref(),
                            &quality,
                            wanted_flac,
                            &srcs,
                            &mut req_id,
                            id,
                            abs,
                            &old,
                            count,
                            &fetched,
                        )
                        .await
                        {
                            RefreshResult::Unsupported => {
                                refresh_supported = false;
                                player::toast("mpv不支持insert-at，链接保鲜停用");
                            }
                            RefreshResult::Desync => {
                                desynced = true;
                                player::toast("队列不同步（索引漂移），暂停换链");
                            }
                            _ => {}
                        }
                    }
                    // 换新失败也照常定位：旧链接未必已到过期时刻，能放就放
                    let cmd =
                        serde_json::json!({"command": ["playlist-play-index", abs]}).to_string();
                    if player::ipc_send(&sock, &cmd).await.is_err() {
                        log::warn("nav", &format!("playlist-play-index {abs} 发送失败"));
                    } else {
                        // 刷+跳完成：按键 hold（◀ 回退/▶ 下一曲）此刻淡出（m0133）
                        player::feedback_clear_hold();
                    }
                    navigated = true;
                    continue;
                }
                player::NavCmd::HeartSwitch { entering } => {
                    // 106-B1/B2：跨心动边界的待播列表暂存/恢复（可逆）。
                    // 进入：pending（原列表未播部分）整体移入 stash，清空后由
                    //   intelligence 推荐接管；切出：丢弃未播推荐，stash 恢复原列表。
                    // 锁序恒 pending→stash（与 seen 扩展一致，防死锁）
                    if entering {
                        let mut p = pending.lock().unwrap_or_else(|e| e.into_inner());
                        let mut s = heart_stash.lock().unwrap_or_else(|e| e.into_inner());
                        let n = p.len();
                        s.append(&mut p);
                        log::info("nav", &format!("进入心动：暂存 {n} 首原列表待播"));
                    } else {
                        let mut p = pending.lock().unwrap_or_else(|e| e.into_inner());
                        let dropped = p.len(); // 心动未播推荐：丢弃
                        p.clear();
                        let mut s = heart_stash.lock().unwrap_or_else(|e| e.into_inner());
                        let restored = s.len();
                        p.append(&mut s);
                        log::info(
                            "nav",
                            &format!(
                                "退出心动：恢复 {restored} 首原列表待播（丢弃 {dropped} 首推荐）"
                            ),
                        );
                    }
                    continue;
                }
                player::NavCmd::ShuffleTail => {
                    // #26：mpv shuffle 恒 no，随机由 ncm 侧洗牌——洗牌 srcs+queue
                    // 未播尾部（同一交换序列保持平行）后删 mpv 尾部按新序重建，
                    // 两边恢复同序（显示/续入/对账全部依赖该同序假设）
                    let start = (pos as usize).saturating_add(1);
                    let tail: Vec<String> = {
                        let mut s = srcs.write().unwrap_or_else(|e| e.into_inner());
                        let mut q = queue.write().unwrap_or_else(|e| e.into_inner());
                        if start >= s.len() {
                            continue; // 全部在播或空队列：无尾可洗
                        }
                        // 尾部双数组同一序列洗牌（106-R4 shuffle_pair；q 短于 s 时
                        // 空尾全跳过，保持「q 平行跟随、越界不换」守卫语义）
                        let q_off = start.min(q.len());
                        shuffle_pair(&mut s[start..], &mut q[q_off..]);
                        s[start..].iter().map(|x| x.loc().to_string()).collect()
                    };
                    // 先 append 洗牌后的新尾——append 全 mpv 版本支持且 feed 续入
                    // 已验证；insert-at 在 0.37 回 invalid parameter（产品 4560 注释），
                    // 「先删后插」在老 mpv 上删了回不来，故先插后删：插入全失败时
                    // 旧尾完好无损。ipc_send 不读响应、mpv 命令队列化，连发安全
                    for url in &tail {
                        let ins =
                            serde_json::json!({"command": ["loadfile", url, "append"]}).to_string();
                        let _ = player::ipc_send(&sock, &ins).await;
                    }
                    // 新尾已挂在旧尾之后：remove keep 连续删 old_tail 次删的全是旧项，
                    // 删完即 [0..keep] + 新序（两边恢复同序）
                    let keep = (pos + 1).min(count);
                    for _ in keep..count {
                        let rm =
                            serde_json::json!({"command": ["playlist-remove", keep]}).to_string();
                        let _ = player::ipc_send(&sock, &rm).await;
                    }
                    log::info(
                        "nav",
                        &format!("ShuffleTail：尾部 {} 项已重排重建", tail.len()),
                    );
                    // 洗尾后立即触发保鲜（m1217 112⑤）：重排到 pos+1.. 的项
                    // 可能 10min+ 未刷（原在保鲜窗口外），mpv append 即
                    // prefetch 旧直链会 403——置保鲜过期，continue 后
                    // NAV_NOTIFY 自唤醒下轮即刷 [cur±5] 新 URL，正式播放前
                    // 替换完成（prefetch 失败仅浪费一次预取，不跳曲）
                    last_back = tokio::time::Instant::now() - std::time::Duration::from_secs(61);
                    navigated = true;
                    continue;
                }
            }
        }
        if navigated {
            // 导航已完成：立即自唤醒下轮读新鲜 pos（对账/保鲜等下轮再跑），
            // 歌名行/窗口判断不再等 2s 周期或本轮剩余重活
            player::NAV_NOTIFY.notify_one();
            continue;
        }
        let srcs_len = srcs.read().unwrap_or_else(|e| e.into_inner()).len() as u64;
        // 对账 v2：count 守门——guard 是唯一结构写者（insert/remove/add 必然改 count，
        // 纯换序不会自发产生），count == srcs_len 即结构对齐，跳过全量拉取
        //（常态轮零额外 IPC，< > 跳转亚秒响应）；count 不等 = 残影/缺项真漂移，
        // 拉全量做集合差修复（playlist_set_diff 总可判定，消除旧两指针
        //「URL 差异无法归类」的静默放行与误报）；toast 只在状态迁移时报
        // count 相等也低频抽检（#20）：count 守门漏掉的等长错位（换序/半更新），
        // 拉全量用 URL 真值 set_diff 兜底——替代已删的 duration 弱代理对账
        //（易变属性当标识误报 358/400，强标识 60s 一次成本可忽略）
        let mut sample_hit = false;
        if count == srcs_len && last_sample_at.elapsed() >= std::time::Duration::from_secs(60) {
            last_sample_at = tokio::time::Instant::now();
            req_id += 1;
            if let Some(pl) = player::ipc_get(&sock, "playlist", req_id).await {
                let files: Vec<String> = pl
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|e| e["filename"].as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                let expect: Vec<String> = srcs
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .map(|s| s.loc())
                    .collect();
                let (phantoms, missing) = playlist_set_diff(&files, &expect);
                if !phantoms.is_empty() || !missing.is_empty() {
                    sample_hit = true;
                    log::info(
                        "reconcile",
                        &format!(
                            "抽检命中：等长错位 files={} expect={} del={} add={}",
                            files.len(),
                            expect.len(),
                            phantoms.len(),
                            missing.len()
                        ),
                    );
                }
            }
        }
        if count != srcs_len || sample_hit {
            if was_aligned {
                if sample_hit {
                    player::toast("检测到队列漂移（等长错位），修复中…");
                } else {
                    player::toast(&format!(
                        "检测到队列漂移（mpv {count} vs 内部 {srcs_len}），修复中…"
                    ));
                }
            }
            if insert_unsupported {
                // 已判定 mpv 无法补缺项：停止重试防刷屏（旧版无限重试之弊），
                // 60s 留一行状态供大规模测试日志回查
                if last_halted_log.elapsed() >= std::time::Duration::from_secs(60) {
                    last_halted_log = tokio::time::Instant::now();
                    log::warn(
                        "reconcile",
                        &format!("halted：mpv {count} vs 内部 {srcs_len}，缺项待补但无 insert-at"),
                    );
                }
            } else if last_repair_at.elapsed()
                >= std::time::Duration::from_secs((2u64 << repair_fails.min(4)).min(30))
            {
                // 指数退避：失败态重试 2s→4s→8s→16s→封顶30s（原每 2s 双全量拉取打满 IPC，A P1-4）
                last_repair_at = tokio::time::Instant::now();
                req_id += 1;
                let mut repaired = false;
                if let Some(pl) = player::ipc_get(&sock, "playlist", req_id).await {
                    let files: Vec<String> = pl
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|e| e["filename"].as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default();
                    let expect: Vec<String> = srcs
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .map(|s| s.loc())
                        .collect();
                    let len_before = files.len(); // insert 前长度：verify 后零变化 = insert 毫无效果
                    let (phantoms, missing) = playlist_set_diff(&files, &expect);
                    let (n_del, n_add) = (phantoms.len(), missing.len());
                    // 对账详情进日志（大规模测试定位用）：残影/缺项位置截断前 30 项防爆行；
                    // 仅 (n_del,n_add) 形状与上次不同才打——失败态退避重试不重复刷同形状
                    if (n_del, n_add) != last_detail {
                        last_detail = (n_del, n_add);
                        log::info(
                            "reconcile",
                            &format!(
                                "repair files={} expect={} del={:?} add={:?}{}",
                                files.len(),
                                expect.len(),
                                &phantoms[..n_del.min(30)],
                                &missing[..n_add.min(30)],
                                if n_del > 30 || n_add > 30 {
                                    " …(截断)"
                                } else {
                                    ""
                                }
                            ),
                        );
                    }
                    // 先降序删残影（原 mpv 坐标），再按目标位升序补缺项；
                    // 列表操作会平移当前曲的 mpv 坐标（音频不换）：同步校正
                    // last_played，防重试 drain 截错位（usize::MAX=未知不校正）
                    let mut ok = true;
                    for p in phantoms.into_iter().rev() {
                        let rm = serde_json::json!({"command": ["playlist-remove", p]}).to_string();
                        if player::ipc_send(&sock, &rm).await.is_err() {
                            log::warn("reconcile", &format!("playlist-remove 发送失败 idx={p}"));
                            ok = false;
                            break;
                        }
                        let lp = last_played.load(std::sync::atomic::Ordering::Relaxed);
                        if lp != usize::MAX && p < lp {
                            last_played.store(lp - 1, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    if ok {
                        for m in missing {
                            let ins =
                            serde_json::json!({"command": ["loadfile", expect[m], "insert-at", m]})
                                .to_string();
                            if player::ipc_send(&sock, &ins).await.is_err() {
                                // mpv 0.37 拒 insert-at（invalid parameter）走这里吗——
                                // ipc_send 只管发不读响应，被拒要靠 verify fail 行定位
                                log::warn(
                                    "reconcile",
                                    &format!("loadfile insert-at 发送失败 idx={m}"),
                                );
                                ok = false;
                                break;
                            }
                            let lp = last_played.load(std::sync::atomic::Ordering::Relaxed);
                            if lp != usize::MAX && m <= lp {
                                last_played.store(lp + 1, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                    }
                    if ok {
                        // 复读验证：新 playlist 与 srcs 全等才算修好（防假修复成功提示）。
                        // 前面的 remove/insert 全是不读响应的 ipc_send（多条独立连接）：
                        // 立即复读会读到中间态——0.41 实测「repair ok=true 却 verify fail」
                        // 与 insert_no_effect 连续误判停修复的根因，先等全部命令落地
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        req_id += 1;
                        let v: Vec<String> = match player::ipc_get(&sock, "playlist", req_id).await
                        {
                            Some(pl2) => pl2
                                .as_array()
                                .map(|a| {
                                    a.iter()
                                        .filter_map(|e| e["filename"].as_str().map(String::from))
                                        .collect()
                                })
                                .unwrap_or_default(),
                            None => {
                                log::warn("reconcile", "复读验证拉取失败（IPC），按未修复计");
                                Vec::new()
                            }
                        };
                        if v == expect {
                            repaired = true;
                            repair_fails = 0;
                            insert_no_effect = 0;
                            count = srcs_len; // 结构已恢复：同轮同步，后续换链/保鲜即刻放行
                            desynced = false;
                            log::info("reconcile", "verify ok：复读全等");
                            player::toast(&format!("✓ 队列已修复（删{n_del}补{n_add}）"));
                        } else {
                            // 验证失败详情（定位 insert-at 被拒/加载竞态等）：
                            // 长度差 + 首个分歧位置 + 两侧前 3 项（500 首也不爆行）
                            let nd = v
                                .iter()
                                .zip(expect.iter())
                                .position(|(a, b)| a != b)
                                .unwrap_or(v.len().min(expect.len()));
                            log::warn(
                            "reconcile",
                            &format!(
                                "verify fail: got {} want {} · first diff @{} · got[..]={:?} want[..]={:?}",
                                v.len(),
                                expect.len(),
                                nd,
                                &v[..v.len().min(3)],
                                &expect[..expect.len().min(3)]
                            ),
                        );
                            // 能力判定：发送成功但复读长度零变化 = insert-at 被静默拒绝
                            //（mpv <0.38 回 invalid parameter，ipc_send 不读响应）。
                            // 连续 3 次 → 与 refresh_entry 共享的 refresh_supported 关闭，
                            // 此后停止对账重试与链接保鲜，明确告知而非无限刷失败
                            if v.len() == len_before {
                                insert_no_effect += 1;
                            } else {
                                insert_no_effect = 0; // 长度有变化=只是加载竞态，不判死
                            }
                            if insert_no_effect >= 3 && refresh_supported {
                                refresh_supported = false;
                                insert_unsupported = true;
                                last_halted_log = tokio::time::Instant::now();
                                log::error(
                                "reconcile",
                                "判定：mpv 无 insert-at（需 ≥0.38），缺项无法自动补——停止对账重试与链接保鲜",
                            );
                                player::toast("mpv 版本过旧（无 insert-at），缺项无法自动补——升级 mpv 或重启播放");
                            }
                        }
                    }
                    if !repaired {
                        repair_fails += 1;
                        desynced = true;
                        // 连续失败 >5 次转静默：保留自愈重试但不刷屏（旧版无限报错之弊）
                        if repair_fails <= 5 {
                            player::toast(&format!(
                                "× 队列修复失败（第{repair_fails}次），稍后重试"
                            ));
                        }
                        // 静默期也留痕（否则第 6 次起日志无迹可查）
                        log::warn(
                            "reconcile",
                            &format!("repair fail #{repair_fails}（ok={ok}）"),
                        );
                    }
                } else {
                    // playlist 拉取失败（IPC/网络瞬断）：静默下轮重试
                    log::warn("reconcile", "playlist 拉取失败（IPC），下轮重试");
                    desynced = true;
                }
            } // end !insert_unsupported
            was_aligned = count == srcs_len;
        } else {
            // 对齐：清修复计数与漂移态（修复成功后的下轮也走这里复位）
            repair_fails = 0;
            desynced = false;
            was_aligned = true;
        }
        // 暂停中：周期性（≥60s）重取已入队的在线 URL 并经 IPC 替换——网易直链
        // ~10min 过期，暂停超时恢复播放会 403；本地文件与当前曲（已在解码器）不动
        // 双向保鲜：播放中每 60s 刷当前曲前/后各 5 首的直链（跳过当前曲——
        // 已在解码器不动），< / > 在窗口内随时可跳且链接必新鲜（60s 刷过、
        // 10min 才过期），免去跳转时同步等刷新的延迟
        if !paused
            && refresh_supported
            && !desynced
            && last_back.elapsed() >= std::time::Duration::from_secs(60)
        {
            last_back = tokio::time::Instant::now();
            // RSS 心跳（m1217 内存审计 111 取证）：随 60s 保鲜周期记一次
            // VmRSS，长跑曲线直接从 run.log 画，OOM 前兆一目了然
            if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
                let rss = status
                    .lines()
                    .find(|l| l.starts_with("VmRSS:"))
                    .unwrap_or("VmRSS: ?");
                log::info("mem", rss);
            }
            let cur = pos as usize;
            let lo = cur.saturating_sub(5);
            let hi = (cur + 6).min(count as usize); // [cur-5, cur+5]，上界含 cur+5
                                                    // 回卷预热（#31）：循环模式播到尾部时 mpv 将自动回卷到头部（不经
                                                    // ncm）——头部直链若已过期（~10min），回卷瞬间 403 逐项跳过直至
                                                    // mpv 整表 broken 退出、ncm 跟退。提前把头部 [0,6) 刷鲜：最后一首
                                                    // 时长 3-4min > 60s 刷新周期，来得及在回卷前完成
                                                    // 回卷预热条件 = wraps_around()（106-R2：从 props 同源派生，
                                                    // 与旧 `cycle==ListLoop || effective_shuffle` 在 8 组合下恒等）
            let st = player::play_state();
            let near_end = st.wraps_around() && cur + 6 >= count as usize;
            let snapshot: Vec<(u64, usize, PlaySrc)> = {
                let q = queue.read().unwrap_or_else(|e| e.into_inner());
                let s = srcs.read().unwrap_or_else(|e| e.into_inner());
                q.iter()
                    .zip(s.iter())
                    .enumerate()
                    .filter(|(i, _)| {
                        let i = *i;
                        (i >= lo && i < hi || (near_end && i < 6)) && i != cur
                    })
                    .map(|(i, ((id, _, _), sc))| (*id, i, sc.clone()))
                    .collect()
            };
            for (id, abs, old) in snapshot.into_iter().rev() {
                if desynced {
                    break;
                }
                match refresh_entry(
                    &sock,
                    &ncm,
                    vip_ncm.as_ref(),
                    &quality,
                    wanted_flac,
                    &srcs,
                    &mut req_id,
                    id,
                    abs,
                    &old,
                    count,
                    &fetched,
                )
                .await
                {
                    RefreshResult::Unsupported => {
                        refresh_supported = false;
                        player::toast("mpv不支持insert-at，链接保鲜停用");
                        break;
                    }
                    RefreshResult::Desync => {
                        desynced = true;
                        player::toast("队列不同步（索引漂移），暂停换链");
                        break;
                    }
                    _ => {}
                }
            }
        }
        // 暂停中：周期性（≥60s）重取已入队 URL 并经 IPC 替换——网易直链
        // ~10min 过期，暂停超时恢复播放会 403；窗口 [pos-3, pos+2]（回退预热+恢复即播），
        // 跳过当前曲（暂停换链有风险）——原实现无上界刷到队尾，长队列会把 guard 卡死数分钟
        if paused
            && refresh_supported
            && !desynced
            && last_refresh.elapsed() >= std::time::Duration::from_secs(60)
        {
            last_refresh = tokio::time::Instant::now();
            let snapshot: Vec<(u64, usize, PlaySrc)> = {
                let q = queue.read().unwrap_or_else(|e| e.into_inner());
                let s = srcs.read().unwrap_or_else(|e| e.into_inner());
                let lo = pos.saturating_sub(3) as usize;
                let hi = ((pos as usize) + 3).min(count as usize);
                q.iter()
                    .zip(s.iter())
                    .enumerate()
                    .skip(lo)
                    .take(hi.saturating_sub(lo))
                    .filter(|(i, _)| *i != pos as usize)
                    .map(|(i, ((id, _, _), sc))| (*id, i, sc.clone()))
                    .collect()
            };
            for (id, abs, old) in snapshot.into_iter().rev() {
                if desynced {
                    break;
                }
                match refresh_entry(
                    &sock,
                    &ncm,
                    vip_ncm.as_ref(),
                    &quality,
                    wanted_flac,
                    &srcs,
                    &mut req_id,
                    id,
                    abs,
                    &old,
                    count,
                    &fetched,
                )
                .await
                {
                    RefreshResult::Unsupported => {
                        refresh_supported = false; // 整个会话只提示一次
                        player::toast("mpv不支持insert-at，暂停刷新停用");
                        break;
                    }
                    RefreshResult::Desync => {
                        desynced = true;
                        player::toast("队列不同步（索引漂移），暂停换链");
                        break;
                    }
                    _ => {}
                }
            }
        }
        // 预追到前方余量 ≥8 首（#29：前移到 pos+3 守门之前——原先 pos<3 时
        // 连 8 首余量都不续，mpv 只剩 3 首缓冲，取址稍慢/失败即播完整表退出；
        // while 自带 pos+8 门槛不会全量预取，403 雪崩风险不变）
        // 预追到前方余量 ≥8 首；取址失败的曲回插队尾轮转（#29 第二层根因：
        // 原先失败即丢曲——36 首几轮内烧光，整表只剩头部；且连续失败 2 首
        // 就 break 出本轮，等下轮 guard 再续，避免网络整体故障时单轮阻塞过久）
        let mut feed_miss: u32 = 0;
        while pos + 8 > count {
            let Some(item) = pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
            else {
                break;
            };
            let t = &item.track;
            // 歌词与取址并发（join!）：原先串行=每首多等一次完整网络往返；
            // 各自超时兜底——取址 30s、歌词 4s（防服务端挂起把 guard 无限冻住，A P2-5）
            // 取址 6s→30s（#29）：单首 fetch_row 是 lossless→官方→VIP→mirror→
            // 第三方串行多级链路，6s 必超时（实测每 6.002s 灭一条），而启动侧
            // fetch_urls 无外层超时所以 6 首能成——预算必须 ≥ 单首完整链路耗时
            let lyric_fut = ncm.lyric(t.id);
            let (loc, out_src, lyric_res) = match &item.src {
                PlaySrc::File(_) => (
                    item.src.loc(),
                    item.src.clone(),
                    tokio::time::timeout(std::time::Duration::from_secs(4), lyric_fut).await,
                ),
                PlaySrc::Url(_) => {
                    let (fetched, lyric) = tokio::join!(
                        tokio::time::timeout(
                            std::time::Duration::from_secs(30),
                            fetch_row(
                                &ncm,
                                vip_ncm.as_ref(),
                                t.id,
                                &quality,
                                true,
                                wanted_flac,
                                true,
                            ),
                        ),
                        tokio::time::timeout(std::time::Duration::from_secs(4), lyric_fut),
                    );
                    let (row, _source, reason, _kind) =
                        fetched.unwrap_or((None, String::new(), "取址超时".to_string(), ""));
                    let url = row
                        .as_ref()
                        .and_then(|r| r["url"].as_str())
                        .filter(|u| !u.is_empty())
                        .map(String::from);
                    let Some(url) = url else {
                        // 失败带原因（#29：原先只写「续取失败」无从定位是超时/无地址/
                        // 版权）；提示入滚动历史先清 overlay 双行防插行打乱光标；
                        // 同时落日志——ui::skip 不进 run.log，远端排查全靠这条
                        let why = if reason.is_empty() {
                            "无播放地址".to_string()
                        } else {
                            reason
                        };
                        if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
                            player::clear_overlay_rows();
                        }
                        ui::skip(&format!("{} · 续取失败（{why}）", item.label));
                        log::warn(
                            "feed",
                            &format!("续取失败 id={} {}：{why}", t.id, item.label),
                        );
                        // 曲回插队尾轮转（#29 第二层：原先 pop 后 continue 即
                        // 永久丢曲——失败一条少一条，36 首几轮烧光）；连续失败
                        // 2 首说明网络/服务整体异常，break 出本轮等下轮再续
                        pending
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push_back(item);
                        feed_miss += 1;
                        if feed_miss >= 2 {
                            break;
                        }
                        continue;
                    };
                    (url.clone(), PlaySrc::Url(url), lyric)
                }
            };
            // 续入即取过址：记时间戳（120）——续入曲稍后被回退时 fresh 直跳，
            // 不再因 map miss 走 Goto 冗余重取（局部 fetched 已出作用域，
            // 此处可见的是 guard 参数共享表）
            if matches!(out_src, PlaySrc::Url(_)) {
                fetched
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(t.id, std::time::Instant::now());
            }
            // 歌词（超时/失败留空，底行 label 占位照常）
            let lines = lyric_res
                .ok()
                .and_then(|r| r.ok())
                .map(|v| lrc::timeline_from_lyric(&v))
                .unwrap_or_default();
            // 先 append 到 mpv，确认命令送达再写 tracks，保持索引对齐
            let cmd = serde_json::json!({"command": ["loadfile", loc, "append"]}).to_string();
            if player::ipc_send(&sock, &cmd).await.is_err() {
                // 瞬时写失败不丢曲也不退出 guard（对账/续喂/快捷键全依赖本循环存活）：
                // item 回插队首下轮重试；mpv 真死由外层 pos/count 连续 3 次失败判定退出
                pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_front(item);
                continue;
            }
            if let Some(ts) = &tracks {
                ts.write()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(player::LyricTrack {
                        label: format!("{} - {}", t.title, t.artists),
                        lines,
                        id: t.id,
                        like_count: t.like_count,
                        red_fetched: false,
                        comment_count: None,
                        cmt_fetched: false,
                    });
            }
            queue.write().unwrap_or_else(|e| e.into_inner()).push((
                t.id,
                format!("{} - {}", t.title, t.artists),
                t.like_count.unwrap_or(0),
            ));
            // srcs 与 queue/mpv 播放列表同步追加（暂停刷新与重试续播按此对齐）
            srcs.write()
                .unwrap_or_else(|e| e.into_inner())
                .push(out_src);
            count += 1;
            fed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            feed_miss = 0; // 取到曲即恢复，连续失败计数清零
        }

        if pos + 3 < count {
            continue; // 距队尾还早
        }
        // pending 耗尽：心动直接续入（不依赖 --roam，m1200）；漫游开则拉私人FM；
        // 都没有则继续轮询（快捷下载监听至 mpv 退出）
        if pending.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            if !roam && player::play_state().cycle != player::Cycle::Heart {
                continue;
            }
            // -n 封顶总播放（m1350 拍板）：已入 mpv 的 count（mpv 不删已播
            // 前缀，含已播）= 已用额度，达 play_limit 即停续入、播完自然
            // 退出；play_limit=0（`-n 0`）不封顶，保持心动/漫游无限流
            let remain = if play_limit == 0 {
                usize::MAX
            } else {
                play_limit.saturating_sub(count as usize)
            };
            if remain == 0 {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                continue;
            }
            // 心动（m1200 重做）：种子=启动时定的起始曲（heart:KEY 或列表首曲，
            // 不随当前曲漂移）、playlistId=我喜欢歌单 id——旧实现缺 pid 参数
            // code=-1 后静默回退私人FM，就是「心动像随机」的根因；
            // 失败打日志重试、不偷换数据源（随机冒充心动=假推荐）
            // 心动专用续入（m1312）：拉大池本地游标消费——count 修复后接口
            // 按 limit 返回，固定种子小池会轮轮撞同一批 → dup 降级重复灌入；
            // 每轮只取 fm_limit 首新的，整批全重复=该种子池耗尽 → 滚到当前曲
            // 做新种子重拉（偏向仍由启动种子主导，滚动只是续命不改拍板语义）
            if player::play_state().cycle == player::Cycle::Heart {
                let base_seed = player::heart_seed();
                let pid = player::heart_pid();
                if base_seed == 0 || pid == 0 {
                    log::warn("heart", "心动 seed/pid 未初始化，跳过推荐");
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    continue;
                }
                let pool = config::fm_limit().max(3) * 10;
                // 每轮续入上限 = min(fm_limit, 封顶剩余额度)
                let take_max = (config::fm_limit().max(1) as usize).min(remain);
                let mut roll = 0u64;
                let mut added = 0usize;
                for _round in 0..3 {
                    let seed = if roll != 0 { roll } else { base_seed };
                    let got = match tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        ncm.intelligence_songs(seed, pid, pool),
                    )
                    .await
                    {
                        Ok(Ok(v)) if !v.is_empty() => {
                            log::info(
                                "heart",
                                &format!(
                                    "intelligence {} 首（seed={seed}{}）",
                                    v.len(),
                                    if roll != 0 { " 滚动" } else { "" }
                                ),
                            );
                            v
                        }
                        Ok(Ok(_)) => {
                            log::warn("heart", "intelligence 返回空");
                            Vec::new()
                        }
                        Ok(Err(e)) => {
                            log::warn("heart", &format!("intelligence 失败：{e:#}"));
                            Vec::new()
                        }
                        Err(_) => {
                            log::warn("heart", "intelligence 超时 10s");
                            Vec::new()
                        }
                    };
                    if got.is_empty() {
                        break;
                    }
                    for song in &got {
                        if added >= take_max {
                            break; // 每轮续入上限 = fm_limit（防灌爆 pending）
                        }
                        let t = Track::from_json(song);
                        if seen.insert(t.id) {
                            pending.lock().unwrap_or_else(|e| e.into_inner()).push_back(
                                PendingItem {
                                    label: format!("{} - {}", t.title, t.artists),
                                    src: PlaySrc::Url(String::new()),
                                    track: t,
                                },
                            );
                            added += 1;
                        }
                    }
                    if added >= take_max {
                        break;
                    }
                    // 整批与已入队重复：该种子的池已耗尽，滚到当前曲重拉
                    let cur = {
                        let q = queue.read().unwrap_or_else(|e| e.into_inner());
                        q.get(pos as usize).map(|(id, _, _)| *id).unwrap_or(0)
                    };
                    if cur == 0 || cur == seed {
                        break; // 拿不到新种子：等下轮再试
                    }
                    roll = cur;
                }
                if added == 0 {
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                }
                dup_streak = 0; // 心动走上面的滚种子，不落 FM 的降级路径
                continue;
            }
            // —— 以下仅漫游私人FM（非心动）——
            let fm = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                ncm.radio_songs(&config::fm_mode(), &config::fm_scene(), config::fm_limit()),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default(); // 超时/错误按空批处理（下轮重试，防 guard 冻结）
            if fm.is_empty() {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                continue;
            }
            let mut added = 0usize;
            for song in fm.iter().take(remain) {
                let t = Track::from_json(song);
                if seen.insert(t.id) {
                    pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_back(PendingItem {
                            label: format!("{} - {}", t.title, t.artists),
                            src: PlaySrc::Url(String::new()),
                            track: t,
                        });
                    added += 1;
                }
            }
            if added == 0 {
                dup_streak += 1;
                if dup_streak < 3 {
                    // 整批与已入队重复：隔 10s 换一批，连 3 批全重复才降级接受防卡死
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    continue;
                }
                dup_streak = 0;
                for song in fm {
                    let t = Track::from_json(&song);
                    seen.insert(t.id);
                    pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_back(PendingItem {
                            label: format!("{} - {}", t.title, t.artists),
                            src: PlaySrc::Url(String::new()),
                            track: t,
                        });
                }
            } else {
                dup_streak = 0;
            }
        }
    }
}

/// Fisher-Yates 交换序列（时间种子 xorshift64*，无外部 rand 依赖）：返回交换对
/// 列表——同一序列可对多个平行数组复用（ShuffleTail 的 srcs/queue 同步洗牌），
/// 也可直接对切片逐对 swap（入队洗牌）（#26：随机一律 ncm 侧，mpv shuffle 恒 no）
/// 对切片整体应用洗牌交换序列（106-R4：启动入队洗牌与 ShuffleTail 尾部洗牌
/// 共用 shuffle_swaps 生成器——两处场景不同但置换本体同一）
fn shuffle_slice<T>(items: &mut [T]) {
    for (i, j) in shuffle_swaps(items.len()) {
        items.swap(i, j);
    }
}

/// 对两个平行切片应用同一洗牌交换序列（106-R4：ShuffleTail 洗 srcs+queue 尾部）。
/// b 允许较短（越界对跳过）：正常 feed 两结构同步 push 恒等长，异常短时
/// 保持「q 平行跟随、越界不换」的既有守卫语义
fn shuffle_pair<T, U>(a: &mut [T], b: &mut [U]) {
    for (i, j) in shuffle_swaps(a.len()) {
        a.swap(i, j);
        if i < b.len() && j < b.len() {
            b.swap(i, j);
        }
    }
}

fn shuffle_swaps(len: usize) -> Vec<(usize, usize)> {
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        | 1;
    let mut swaps = Vec::with_capacity(len);
    for i in (1..len).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        swaps.push((i, (seed as usize) % (i + 1)));
    }
    swaps
}

#[cfg(test)]
mod shuffle_tests {
    /// shuffle_swaps 必须是 0..len 的合法置换：每对交换合法且结果不丢不重
    ///（丢/重项会破坏 srcs/ts/mpv 三方同序——#26 错位的结构前提）
    #[test]
    fn swaps_form_permutation() {
        for len in [0usize, 1, 2, 7, 64] {
            let mut idx: Vec<usize> = (0..len).collect();
            for (i, j) in super::shuffle_swaps(len) {
                assert!(i < len && j < len, "越界: {i},{j} len={len}");
                idx.swap(i, j);
            }
            let mut sorted = idx.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, (0..len).collect::<Vec<_>>(), "len={len} 非置换");
        }
    }

    /// 同一种子生成的交换序列对平行数组产生一致的重排（srcs/queue 同步假设）
    #[test]
    fn same_swaps_reorder_parallel_arrays_identically() {
        let a: Vec<u32> = (0..16).collect();
        let mut b = a.clone();
        let swaps = super::shuffle_swaps(a.len());
        let mut a2 = a.clone();
        for (i, j) in &swaps {
            a2.swap(*i, *j);
            b.swap(*i, *j);
        }
        assert_eq!(a2, b);
        assert_ne!(a2, a, "16 元素洗牌应改变顺序（概率极低）");
    }

    /// 106-R4：shuffle_pair 对平行数组应用同序列（ShuffleTail srcs+queue 同步假设），
    /// b 较短时越界对跳过（q 平行跟随守卫）
    #[test]
    fn shuffle_pair_keeps_parallel_sync_and_short_b_guard() {
        let base: Vec<u32> = (0..16).collect();
        let mut a1 = base.clone();
        let mut b1 = base.clone();
        super::shuffle_pair(&mut a1, &mut b1);
        assert_eq!(a1, b1, "等长平行数组同序");
        assert_ne!(a1, base, "16 元素洗牌应改变顺序（概率极低）");
        // b 短于 a：不 panic、b 元素不丢
        let mut short: Vec<u32> = (0..5).collect();
        let orig_short = short.clone();
        super::shuffle_pair(&mut a1, &mut short);
        let mut sorted = short.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, orig_short, "短 b 不丢项");
    }

    /// 106-R4：shuffle_slice = 单数组整体洗牌（启动入队路径），结果是置换
    #[test]
    fn shuffle_slice_is_permutation() {
        let mut v: Vec<u32> = (0..32).collect();
        super::shuffle_slice(&mut v);
        let mut sorted = v.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..32).collect::<Vec<_>>(), "不丢不重");
    }
}

#[cfg(test)]
mod pick_items_tests {
    use super::*;

    fn items() -> Vec<Value> {
        vec![
            serde_json::json!({"id": 1, "name": "晴天", "ar": [{"name": "周杰伦"}], "dt": 40000}),
            serde_json::json!({"id": 2, "name": "Live版", "ar": [{"name": "张三"}], "dt": 40000}),
            serde_json::json!({"id": 3, "name": "夜曲", "ar": [{"name": "周杰伦"}], "dt": 40000}),
        ]
    }

    fn ids(v: &[Value]) -> Vec<u64> {
        v.iter().map(|x| x["id"].as_u64().unwrap()).collect()
    }

    /// m1177 `-d` 选择器修饰：整串提取、作用于选择结果、滤空专属报错
    #[test]
    fn pick_with_mods() {
        let it = items();
        // 无修饰回归
        assert_eq!(ids(&pick_items(&it, "1,3").unwrap()), vec![1, 3]);
        assert_eq!(ids(&pick_items(&it, "all").unwrap()), vec![1, 2, 3]);
        // all + 内容过滤（括号内空格不破 token 切分）
        assert_eq!(
            ids(&pick_items(&it, "all[search:live 版]").unwrap()),
            vec![2]
        );
        // 裸修饰 = 作用全部
        assert_eq!(
            ids(&pick_items(&it, "[search:周杰伦]").unwrap()),
            vec![1, 3]
        );
        // 单号 + 修饰：段外语义=先选后滤
        assert_eq!(ids(&pick_items(&it, "3[search:夜曲]").unwrap()), vec![3]);
        let err = pick_items(&it, "3[search:晴天]").unwrap_err().to_string();
        assert!(err.contains("修饰后无匹配"), "got: {err}");
        // dur 预算：全选 120s、预算 30s → 只收首首
        assert_eq!(ids(&pick_items(&it, "all[dur:30s]").unwrap()), vec![1]);
        // 错误路径
        let err = pick_items(&it, "all[search:x").unwrap_err().to_string();
        assert!(err.contains("未闭合"), "got: {err}");
        let err = pick_items(&it, "all[foo:1]").unwrap_err().to_string();
        assert!(err.contains("未知修饰符"), "got: {err}");
        // 既有错误回归
        let err = pick_items(&it, "9").unwrap_err().to_string();
        assert!(err.contains("选择超出范围"), "got: {err}");
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;
    use clap::Parser;

    /// Unix 秒 → 日期：已知时间点与闰年边界
    #[test]
    fn fmt_unix_date_known_points() {
        assert_eq!(fmt_unix_date(0), "1970-01-01");
        assert_eq!(fmt_unix_date(1_760_000_000), "2025-10-09");
        assert_eq!(fmt_unix_date(1_709_164_800), "2024-02-29"); // 闰日
        assert_eq!(fmt_unix_date(-86_400), "1969-12-31"); // 负数（1970 前）
    }

    /// 未知首参不再注入 dl，由 clap 报 unrecognized subcommand
    #[test]
    fn unknown_first_arg_is_not_search_or_dl() {
        assert!(Cli::try_parse_from(["ncm", "259138"]).is_err());
        assert!(Cli::try_parse_from(["ncm", "moon"]).is_err());
        // 真正未知词同样报错
        assert!(Cli::try_parse_from(["ncm", "bogus", "259138"]).is_err());
        // 显式子命令不受影响
        assert!(Cli::try_parse_from(["ncm", "download", "259138"]).is_ok());
        assert!(Cli::try_parse_from(["ncm", "dl", "259138"]).is_ok());
    }

    /// download 为正式名，dl 为别名，同一 variant
    #[test]
    fn download_alias_parses() {
        let a = Cli::try_parse_from(["ncm", "download", "1"]).unwrap();
        let b = Cli::try_parse_from(["ncm", "dl", "1"]).unwrap();
        assert!(matches!(a.cmd, Some(Commands::Download { .. })));
        assert!(matches!(b.cmd, Some(Commands::Download { .. })));
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    /// 真残影/真缺项：mpv 多尾项、srcs 缺尾项 → 集合差正常给出位置
    #[test]
    fn set_diff_tail_phantom_and_missing() {
        let (p, m) = playlist_set_diff(&s(&["a", "b", "x"]), &s(&["a", "b"]));
        assert_eq!(p, vec![2]);
        assert!(m.is_empty());
        let (p, m) = playlist_set_diff(&s(&["a", "b"]), &s(&["a", "b", "c"]));
        assert!(p.is_empty());
        assert_eq!(m, vec![2]);
        // 全等：无操作
        let (p, m) = playlist_set_diff(&s(&["a", "b"]), &s(&["a", "b"]));
        assert!(p.is_empty() && m.is_empty());
        // 中段残影+缺项混合：删/补位置各自正确
        let (p, m) = playlist_set_diff(&s(&["a", "x", "b"]), &s(&["a", "b", "c"]));
        assert_eq!(p, vec![1]);
        assert_eq!(m, vec![2]);
    }

    /// 顺序交换（count 相等）：集合差为空 → 不修（宁不修不乱）。
    /// 旧两指针此场景 Err 放行且伴随误报「队列不同步」（用户症状④），v2 静默信任。
    #[test]
    fn set_diff_swap_is_not_touched() {
        let (p, m) = playlist_set_diff(&s(&["a", "c", "b", "d"]), &s(&["a", "b", "c", "d"]));
        assert!(
            p.is_empty() && m.is_empty(),
            "纯换序 count 相等不得产生修复动作"
        );
    }

    /// 重复 URL：multiset 计数——数量差正确归类，数量相等不误判
    #[test]
    fn set_diff_duplicate_url_multiset() {
        // mpv=[a,a,b] vs 内部=[a,b,a]：同集合不同顺序 → 空
        let (p, m) = playlist_set_diff(&s(&["a", "a", "b"]), &s(&["a", "b", "a"]));
        assert!(p.is_empty() && m.is_empty());
        // mpv 多一个 a → phantom 是第二个 a（位置 1）
        let (p, m) = playlist_set_diff(&s(&["a", "a", "b"]), &s(&["a", "b"]));
        assert_eq!(p, vec![1]);
        assert!(m.is_empty());
        // 内部多一个 a → missing 是期望位置 2 的 a
        let (p, m) = playlist_set_diff(&s(&["a", "b"]), &s(&["a", "b", "a"]));
        assert!(p.is_empty());
        assert_eq!(m, vec![2]);
    }

    /// 命令 → 板块映射（决定用哪个 profile 凭据）
    #[test]
    fn section_of_commands() {
        let cases: Vec<(Vec<&str>, &str)> = vec![
            (vec!["ncm", "dl", "1"], "download"),
            (vec!["ncm", "download", "--daily"], "download"),
            (vec!["ncm", "play", "--roam"], "roam"),
            (vec!["ncm", "play", "--daily"], "recommend"),
            (vec!["ncm", "play", "--roam", "--daily"], "roam"),
            (vec!["ncm", "play", "259138"], "play"),
            (vec!["ncm", "play", "daily"], "play"), // 旧别名已移除：daily 现按关键词搜索
            (vec!["ncm", "recommend"], "recommend"),
            (vec!["ncm", "search", "moon"], "search"),
            (vec!["ncm", "info", "playlist", "1"], "list"),
            (vec!["ncm", "info", "song", "1"], "list"),
            (vec!["ncm", "info", "comment", "1"], "list"),
            (vec!["ncm", "info", "subs"], "list"),
            (vec!["ncm", "info", "cloud"], "list"),
            (vec!["ncm", "version"], "default"),
        ];
        for (args, want) in cases {
            let cli = Cli::try_parse_from(args.clone()).expect("应解析成功");
            assert_eq!(section_of(cli.cmd.as_ref()), want, "{args:?}");
        }
    }

    /// download -y 与 info song 子命令解析
    #[test]
    fn download_yes_flag_and_info_song_parsed() {
        let cli = Cli::try_parse_from(["ncm", "download", "1", "-y", "--quality", "standard"])
            .expect("-y 与 --quality 应解析成功");
        match cli.cmd {
            Some(Commands::Download { ref opts, .. }) => {
                assert!(opts.yes, "-y 应置 yes");
                assert_eq!(opts.quality.as_deref(), Some("standard"));
            }
            other => {
                let _ = other;
                panic!("应为 download 命令");
            }
        }
        let cli =
            Cli::try_parse_from(["ncm", "info", "song", "1", "--json"]).expect("info song 解析");
        match cli.cmd {
            Some(Commands::Info {
                action: InfoAction::Song { ref target, json },
            }) => {
                assert_eq!(target, "1");
                assert!(json);
            }
            other => {
                let _ = other;
                panic!("应为 info song 命令");
            }
        }
    }

    /// `--` 之后的参数全部透传给播放器，不被 ncm 自身选项解析拦截
    #[test]
    fn trailing_player_args_parsed() {
        let cli = Cli::try_parse_from([
            "ncm",
            "play",
            "123",
            "--no-lyric",
            "--",
            "--volume",
            "60",
            "--ao",
            "alsa",
        ])
        .expect("应解析成功");
        match cli.cmd {
            Some(Commands::Play {
                player_args,
                no_lyric,
                ..
            }) => {
                assert!(no_lyric);
                assert_eq!(
                    player_args,
                    ["--volume", "60", "--ao", "alsa"].map(std::ffi::OsString::from)
                );
            }
            _ => panic!("应为 Play 命令"),
        }
    }

    /// picUrl 三处兼容取值：al（网易详情）、album（另一形状）、顶层；空串/缺失为 None
    #[test]
    fn pick_pic_url_fallback_shapes() {
        use serde_json::json;
        assert_eq!(
            super::pick_pic_url(&json!({"al": {"picUrl": "http://a/p.jpg"}})),
            Some("http://a/p.jpg")
        );
        assert_eq!(
            super::pick_pic_url(&json!({"album": {"picUrl": "http://b/p.jpg"}})),
            Some("http://b/p.jpg")
        );
        assert_eq!(
            super::pick_pic_url(&json!({"picUrl": "http://c/p.jpg"})),
            Some("http://c/p.jpg")
        );
        assert_eq!(super::pick_pic_url(&json!({"al": {"picUrl": ""}})), None);
        assert_eq!(super::pick_pic_url(&json!({"name": "无图"})), None);
    }

    /// -t 支持数字、别名、逗号分隔，解析为去重 Vec<u32>
    #[test]
    fn search_type_flag_parses() {
        let cli = Cli::try_parse_from(["ncm", "search", "-t", "1,1000", "moon"]).unwrap();
        match cli.cmd {
            Some(Commands::Search { types, .. }) => assert_eq!(types, vec![1, 1000]),
            _ => panic!("应为 Search"),
        }
        let cli = Cli::try_parse_from(["ncm", "search", "-t", "song,playlist,SONG", "x"]).unwrap();
        match cli.cmd {
            // value_parser 逐 token 解析；去重在 handler 做，此处断言解析值
            Some(Commands::Search { types, .. }) => assert_eq!(types, vec![1, 1000, 1]),
            _ => panic!("应为 Search"),
        }
        // 未知别名 → clap 解析错误
        assert!(Cli::try_parse_from(["ncm", "search", "-t", "bogus", "x"]).is_err());
        // 不给 -t 默认 [1]
        let cli = Cli::try_parse_from(["ncm", "search", "moon"]).unwrap();
        match cli.cmd {
            Some(Commands::Search { types, .. }) => assert_eq!(types, vec![1]),
            _ => panic!("应为 Search"),
        }
    }

    /// recommend -t 值域与默认
    #[test]
    fn recommend_type_flag_parses() {
        use crate::RecKind;
        // 默认 daily
        let cli = Cli::try_parse_from(["ncm", "recommend"]).unwrap();
        match cli.cmd {
            Some(Commands::Recommend { types, .. }) => {
                assert_eq!(types, vec![RecKind::Daily])
            }
            _ => panic!("应为 Recommend"),
        }
        // 逗号多值
        let cli = Cli::try_parse_from(["ncm", "recommend", "-t", "fm,radar"]).unwrap();
        match cli.cmd {
            Some(Commands::Recommend { types, .. }) => {
                assert_eq!(types, vec![RecKind::Fm, RecKind::Radar])
            }
            _ => panic!("应为 Recommend"),
        }
        // 未知值报错
        assert!(Cli::try_parse_from(["ncm", "recommend", "-t", "nope"]).is_err());
    }

    /// like 目标链接拦截：非歌曲链接（专辑/歌单/歌手）直接拒绝，歌曲链接/纯 ID 放行
    #[test]
    fn like_url_must_be_song() {
        // 纯 ID / 歌曲链接放行
        assert!(require_song_url("259138").is_ok());
        assert!(require_song_url("https://music.163.com/#/song?id=259138").is_ok());
        assert!(require_song_url("https://music.163.com/song/259138/?userid=1").is_ok());
        // 专辑/歌单/歌手链接拒绝（其 id 段是别的实体的 ID，误加会收藏成无关歌曲）
        assert!(require_song_url("https://music.163.com/#/album?id=38467536").is_err());
        assert!(require_song_url("https://music.163.com/#/playlist?id=3778678").is_err());
        assert!(require_song_url("https://music.163.com/#/artist?id=6452").is_err());
    }

    /// 快捷请求去重语义：同曲同操作多次按下合并为一次；d/l 互不影响
    #[test]
    fn quick_req_dedup_by_kind_and_id() {
        let reqs: Vec<(player::Quick, u64, String)> = vec![
            (player::Quick::Like, 1, "A".into()),
            (player::Quick::Like, 1, "A".into()), // 重复按下 → 合并
            (player::Quick::Download, 1, "A".into()), // 同曲不同操作 → 保留
            (player::Quick::Like, 2, "B".into()),
        ];
        let mut seen = std::collections::HashSet::new();
        let kept: Vec<(player::Quick, u64)> = reqs
            .into_iter()
            .filter(|(k, id, _)| seen.insert((*k, *id)))
            .map(|(k, id, _)| (k, id))
            .collect();
        assert_eq!(
            kept,
            vec![
                (player::Quick::Like, 1),
                (player::Quick::Download, 1),
                (player::Quick::Like, 2)
            ]
        );
    }

    #[test]
    fn apply_state_to_args_replaces_three_props() {
        // 106-B3：respawn 前剔除启动固化的三属性、按当前状态重推
        let mut args = vec![
            "--ao=pulse".to_string(),
            "--shuffle=no".to_string(),
            "--loop-playlist=no".to_string(),
            "--loop-file=no".to_string(),
            "--ytdl=no".to_string(),
        ];
        let st = player::PlayState::new(player::Cycle::ListLoop, false);
        apply_state_to_args(&mut args, st);
        assert_eq!(
            args,
            vec![
                "--ao=pulse".to_string(),
                "--ytdl=no".to_string(),
                "--shuffle=no".to_string(),
                "--loop-playlist=inf".to_string(),
                "--loop-file=no".to_string(),
            ],
            "剔除旧三属性后按 ListLoop 重推，其余参数原序保留"
        );
        // 幂等：反复 respawn 不累积重复参数
        apply_state_to_args(&mut args, st);
        assert_eq!(args.len(), 5, "二次调用长度不变（不累积）");
        // 运行期切到心动：respawn 带的是新状态而非启动值（106-B3 核心）
        let heart = player::PlayState::new(player::Cycle::Heart, true);
        apply_state_to_args(&mut args, heart);
        assert!(args.contains(&"--loop-playlist=no".to_string()));
        assert!(args.contains(&"--loop-file=no".to_string()));
        assert_eq!(args.iter().filter(|a| a.starts_with("--loop-")).count(), 2);
        // 单曲循环：loop-file=inf 才是它的回卷语义
        let single = player::PlayState::new(player::Cycle::SingleLoop, false);
        apply_state_to_args(&mut args, single);
        assert!(args.contains(&"--loop-file=inf".to_string()));
        assert!(args.contains(&"--loop-playlist=no".to_string()));
    }
}
