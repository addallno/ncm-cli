//! 曲目字段提取、文件名模板、目标解析
use crate::api::Ncm;
use anyhow::{bail, Result};
use serde_json::Value;

/// 统一的曲目信息（兼容 artists/ar、album/al 两种接口命名）
#[derive(Clone)]
pub struct Track {
    pub id: u64,
    pub title: String,
    pub artists: String,
    pub album: String,
    pub duration_ms: u64,
    pub no: u64,
    pub publish_ms: i64,
    /// 喜欢人数（likeCount/likedCount，无则 0）
    /// 喜欢人数；None=接口无该字段（FM/日推来源有，歌单/搜索无，靠 red/count 补取）
    pub like_count: Option<u64>,
}

impl Track {
    pub fn from_json(v: &Value) -> Self {
        let artists = v
            .get("artists")
            .or_else(|| v.get("ar"))
            .and_then(|a| a.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x["name"].as_str())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .unwrap_or_default();
        let album = v
            .get("album")
            .or_else(|| v.get("al"))
            .map(|a| a["name"].as_str().unwrap_or(""))
            .unwrap_or("")
            .to_string();
        let publish = v
            .get("album")
            .or_else(|| v.get("al"))
            .and_then(|a| a["publishTime"].as_i64())
            .unwrap_or(0);
        Self {
            id: v["id"].as_u64().unwrap_or(0),
            title: v["name"].as_str().unwrap_or("").to_string(),
            artists,
            album,
            duration_ms: v["duration"]
                .as_u64()
                .or_else(|| v["dt"].as_u64())
                .unwrap_or(0),
            no: v["no"]
                .as_u64()
                .or_else(|| v["position"].as_u64())
                .unwrap_or(0),
            publish_ms: publish,
            like_count: v["likeCount"].as_u64().or_else(|| v["likedCount"].as_u64()),
        }
    }

    /// 渲染文件名模板：{track} {artists} {album} {title} {id} {year} {no} {duration}
    pub fn render_name(&self, template: &str) -> String {
        let year = if self.publish_ms > 0 {
            let secs = self.publish_ms / 1000;
            let dt = time_from_unix(secs);
            format!("{dt:04}")
        } else {
            String::new()
        };
        let values: [(&str, String); 8] = [
            ("track", self.title.clone()),
            ("artists", self.artists.clone()),
            ("album", self.album.clone()),
            ("title", format!("{} - {}", self.title, self.artists)),
            ("id", self.id.to_string()),
            ("year", year),
            ("no", self.no.to_string()),
            ("duration", self.duration_ms.to_string()),
        ];
        let mut out = template.to_string();
        for (key, val) in values {
            out = out.replace(&format!("{{{key}}}"), &val);
        }
        sanitize(&out)
    }
}

/// 极简年份换算（避免引入 chrono 依赖）
fn time_from_unix(secs: i64) -> i64 {
    let days = secs.div_euclid(86_400);
    // 1970-01-01 起，按 400 年闰年循环估算年份（对 publishTime 精度足够）
    let mut year = 1970;
    let mut left = days;
    loop {
        let len = if is_leap(year) { 366 } else { 365 };
        if left < len {
            break;
        }
        left -= len;
        year += 1;
    }
    year
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// 去掉文件系统非法字符，限制长度
pub fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\r' | '\n' | '\t' => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').to_string();
    // 按字节截断（ext4/NTFS 单文件名上限 255 字节；CJK 每字 3 字节，字符数上限兜不住）
    let mut out: String = String::new();
    for c in trimmed.chars().take(150) {
        if out.len() + c.len_utf8() > 200 {
            break;
        }
        out.push(c);
    }
    if out.is_empty() {
        out = "unknown".into();
    }
    out
}

pub fn hms(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// 解析目标字符串：返回 (类别, id, 是否显式指定类别)。
/// 显式 = 带 `list./album./artist.` 前缀或可识别的 URL；纯数字不算。
fn parse_target(target: &str) -> Result<(&'static str, String, bool)> {
    let target = target.trim();
    let (mut kind, mut id, mut explicit) = ("song", String::new(), false);

    if target.chars().all(|c| c.is_ascii_digit()) && !target.is_empty() {
        id = target.to_string();
    } else if let Some((k, v)) = target.split_once('.').filter(|&(k, v)| {
        matches!(k, "list" | "song" | "album" | "artist") && v.chars().all(|c| c.is_ascii_digit())
    }) {
        kind = match k {
            "list" => "playlist",
            "album" => "album",
            "artist" => "artist",
            _ => "song",
        };
        id = v.to_string();
        explicit = true;
    } else if target.starts_with("http") {
        kind = if target.contains("playlist") {
            "playlist"
        } else if target.contains("album") {
            "album"
        } else if target.contains("artist") {
            "artist"
        } else {
            "song"
        };
        explicit = kind != "song";
        if let Some(pos) = target.find("?id=") {
            id = target[pos + 4..]
                .split(['&', '#'])
                .next()
                .unwrap_or("")
                .to_string();
        }
        if !id.chars().all(|c| c.is_ascii_digit()) {
            let path = target.split('?').next().unwrap_or("");
            let tail = path.trim_end_matches('/');
            if let Some((_, last)) = tail.rsplit_once('/') {
                if last.chars().all(|c| c.is_ascii_digit()) && !last.is_empty() {
                    id = last.to_string();
                }
            }
        }
    }

    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        bail!("无法识别的目标: {target}");
    }
    Ok((kind, id, explicit))
}

/// 解析目标：ID / 链接 / list.123 → 曲目列表 + 描述
/// `-n`/`-r` 段落选举（m1334 定稿）：多段有序拼接 + `~` reverse 块。
/// 段：`N`/`-N`/`^N`/`*N` 前 N、`A-B` 区间、`A*`/`A-`/`A$` 到尾、
/// `*`/`^-$` 全部、`^`/`$` 单点、`$N` 末尾 N；运算：`,` 多段
///（书写序=播放序、先写先得去重）、`~块` 对称反转（i→L+1-i，块内升序）。
/// breaking（m1334）：`,` 不再是区间分隔（旧 `10,30`=10到30 → 现=前10并前30）
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RangeSpec {
    segs: Vec<Seg>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Seg {
    block: Block,
    rev: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Block {
    /// 全部（`*` / `0` / `^-$`）
    All,
    /// 前 N（`N`/`-N`/`^N`/`*N`；`$N`=末尾N 归一化为 rev+Head）
    Head(usize),
    /// 第 A..B（B=None 到尾）
    Span(usize, Option<usize>),
}

impl RangeSpec {
    /// 是否显式给了选举范围（segs 非空）：`-n 0`/空=不封顶（心动/漫游
    /// 无限续入），显式范围则以选举总量封顶总播放（m1350 拍板）
    pub fn is_explicit(&self) -> bool {
        !self.segs.is_empty()
    }

    /// resolve 阶段需拉取的条数：0=全量（全体/到尾/`~` 反转依赖总长），
    /// 否则取各段右端最大（多段 m1334）
    pub fn fetch_count(&self) -> usize {
        if self.segs.is_empty() {
            return 0; // 0/空=全部
        }
        if self
            .segs
            .iter()
            .any(|s| s.rev || matches!(s.block, Block::All | Block::Span(_, None)))
        {
            return 0;
        }
        self.segs
            .iter()
            .map(|s| match s.block {
                Block::Head(n) => n,
                Block::Span(_, Some(b)) => b,
                // None 已被上面的 any 早退拦下，此处仅为编译穷尽
                Block::Span(_, None) | Block::All => 0,
            })
            .max()
            .unwrap_or(0)
    }

    /// 对完整列表选举：按段书写序拼接、块内恒升序、先写先得去重——
    /// 在原始列表获取之后、shuffle 等模式处理之前调用（m1200：先选段再模式化）
    pub fn apply(&self, songs: &mut Vec<Value>) {
        if self.segs.is_empty() {
            return; // 0/空=全部
        }
        let l = songs.len();
        let mut seen = std::collections::HashSet::new();
        let mut order: Vec<usize> = Vec::new();
        for seg in &self.segs {
            let mut idx: Vec<usize> = match &seg.block {
                Block::All => (1..=l).collect(),
                Block::Head(n) => (1..=(*n).min(l)).collect(),
                Block::Span(a, b) => {
                    let end = (*b).unwrap_or(l).min(l);
                    if *a > end {
                        Vec::new() // 起点超长：截空不 panic
                    } else {
                        (*a..=end).collect()
                    }
                }
            };
            if seg.rev {
                // `~` 反转：对称映射后块内恢复升序（`~10`=末尾10 仍正序播放）
                idx = idx.into_iter().map(|i| l + 1 - i).collect();
                idx.sort_unstable();
            }
            for i in idx {
                if seen.insert(i) {
                    order.push(i);
                }
            }
        }
        // 恒等（如 `*` 全选）不重建，免整表 clone
        if order.len() == l && order.iter().enumerate().all(|(k, &v)| v == k + 1) {
            return;
        }
        let src = std::mem::take(songs);
        *songs = order.iter().map(|&i| src[i - 1].clone()).collect();
    }
}

/// 解析 `-r`/`-n` 选举值（clap value_parser，m1334 定稿语法）：
/// 段以 `,` 分隔按书写序拼接；段内 `N`/`-N`/`^N`/`*N` 前 N、`A-B` 区间、
/// `A*`/`A-`/`A$` 到尾、`*` 全部、`^`/`$` 单点、`$N` 末尾 N、`~块` 反转
pub fn parse_range(s: &str) -> std::result::Result<RangeSpec, String> {
    let whole = s.trim();
    if whole.is_empty() || whole == "0" {
        return Ok(RangeSpec::default()); // 0/空=全部（旧语义兼容）
    }
    let mut segs = Vec::new();
    for part in whole.split(',') {
        segs.push(parse_seg(part.trim(), whole)?);
    }
    Ok(RangeSpec { segs })
}

/// 单段解析；`whole` 用于错误文案回显用户原始输入
fn parse_seg(p: &str, whole: &str) -> std::result::Result<Seg, String> {
    let bad = || -> String {
        format!(
            "无效段落 {whole:?}：须为 N / A-B / A* / ^ / $ / $N 或 ~块反转，\
             逗号分多段（如 2-47,~30、*9,16*）"
        )
    };
    if p.is_empty() {
        return Err(bad()); // 空段：`10,` / `1,,2`
    }
    // `~` 反转前缀（m1336：`!` 有逻辑非歧义弃用；A/E 字母端点不采用）；
    // 循环剥离支持 `~~` 双重反转（还原）
    let mut rev = false;
    let mut p = p;
    while let Some(rest) = p.strip_prefix('~') {
        rev = !rev;
        p = rest.trim();
    }
    if p.is_empty() {
        return Err(bad());
    }
    // 全部 / 单点锚
    if p == "*" || p == "^-$" {
        return Ok(Seg {
            block: Block::All,
            rev,
        });
    }
    if p == "^" {
        return Ok(Seg {
            block: Block::Span(1, Some(1)),
            rev,
        });
    }
    if p == "$" {
        // 最后 1 首 = 反转(前1)
        return Ok(Seg {
            block: Block::Head(1),
            rev: !rev,
        });
    }
    // `$N` 末尾 N（锚点速记 = `~N`）
    if let Some(rest) = p.strip_prefix('$') {
        let n = parse_idx(rest).ok_or_else(bad)?;
        return Ok(Seg {
            block: Block::Head(n),
            rev: !rev,
        });
    }
    // `-N` 前 N（clap 会把 "-10" 当值传入）
    if let Some(rest) = p.strip_prefix('-') {
        let n: usize = rest.trim().parse().map_err(|_| bad())?;
        return Ok(Seg {
            block: if n == 0 { Block::All } else { Block::Head(n) },
            rev,
        });
    }
    // `^N` / `*N` 前 N
    if let Some(rest) = p.strip_prefix(['^', '*']) {
        let n = parse_idx(rest).ok_or_else(bad)?;
        return Ok(Seg {
            block: Block::Head(n),
            rev,
        });
    }
    // 裸 `N` 前 N（m1200 主推形态）
    if let Ok(n) = p.parse::<usize>() {
        return Ok(Seg {
            block: if n == 0 { Block::All } else { Block::Head(n) },
            rev,
        });
    }
    // `A-B` / `A-` / `A-$` 区间（`-` 为唯一区间分隔）
    if let Some((a_s, b_s)) = p.split_once('-') {
        let a = parse_idx(a_s).ok_or_else(bad)?;
        let b_s = b_s.trim();
        if b_s.is_empty() || b_s == "$" {
            return Ok(Seg {
                block: Block::Span(a, None),
                rev,
            });
        }
        let b = parse_idx(b_s).ok_or_else(bad)?;
        if b < a {
            return Err(format!("段落终点 {b} 小于起点 {a}"));
        }
        return Ok(Seg {
            block: Block::Span(a, Some(b)),
            rev,
        });
    }
    // `A*` / `A$` 到尾
    if let Some((a_s, b_s)) = p.split_once('*').or_else(|| p.split_once('$')) {
        if b_s.trim().is_empty() {
            let a = parse_idx(a_s).ok_or_else(bad)?;
            return Ok(Seg {
                block: Block::Span(a, None),
                rev,
            });
        }
        return Err(bad());
    }
    Err(bad())
}

/// 位置解析：1-based 正整数（0 与乱码返回 None）
fn parse_idx(s: &str) -> Option<usize> {
    let n: usize = s.trim().parse().ok()?;
    (n >= 1).then_some(n)
}

pub async fn resolve_target(
    ncm: &Ncm,
    target: &str,
    prefer_artist: bool,
    limit: usize, // >0 时歌单拉取先截 id（play -r 下沉；单曲/下载传 0 全量）
) -> Result<(Vec<Value>, String)> {
    let (kind, id, explicit) = parse_target(target)?;
    let kind = if !explicit && prefer_artist {
        "artist"
    } else {
        kind
    };
    resolve_kind(ncm, kind, &id, limit).await
}

/// list 命令专用：显式类别按前缀/URL 解析；纯数字依次尝试 歌单 → 专辑 → 歌手
/// limit>0 时下沉到歌单拉取先截 id 再取详情（O(全量)→O(limit)，C P0）
pub async fn resolve_list(ncm: &Ncm, target: &str, limit: usize) -> Result<(Vec<Value>, String)> {
    let (kind, id, explicit) = parse_target(target)?;
    if explicit {
        return resolve_kind(ncm, kind, &id, limit).await;
    }
    let mut last_err = anyhow::anyhow!("未找到内容");
    for kind in ["playlist", "album", "artist"] {
        match resolve_kind(ncm, kind, &id, limit).await {
            Ok((songs, desc)) if !songs.is_empty() => return Ok((songs, desc)),
            Ok(_) => {}
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

async fn resolve_kind(
    ncm: &Ncm,
    kind: &str,
    id: &str,
    limit: usize,
) -> Result<(Vec<Value>, String)> {
    let id: u64 = id.parse()?;
    match kind {
        // 仅歌单经 song_detail 全量拉取，limit 在此生效；专辑/歌手响应自带全量（截断省不了网络）
        "playlist" => {
            let (songs, name) = ncm.playlist(id, limit).await?;
            Ok((songs, format!("歌单 {name}（{id}）")))
        }
        "album" => {
            let (songs, name) = ncm.album(id).await?;
            Ok((songs, format!("专辑 {name}（{id}）")))
        }
        "artist" => {
            let (songs, name) = ncm.artist(id).await?;
            Ok((songs, format!("歌手 {name}（{id}）")))
        }
        _ => {
            let songs = ncm.song_detail(&[id]).await?;
            if songs.is_empty() {
                bail!("歌曲 {id} 不存在或无版权");
            }
            let name = songs[0]["name"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| id.to_string());
            Ok((songs, format!("单曲 {name}（{id}）")))
        }
    }
}

/// 搜索结果首行歌手名（显示用）
pub fn first_artist(v: &Value) -> String {
    v.get("artists")
        .or_else(|| v.get("ar"))
        .and_then(|a| a.as_array())
        .and_then(|arr| arr.first())
        .and_then(|x| x["name"].as_str())
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod sanitize_tests {
    use super::*;

    /// CJK 文件名按字节截断：150 个汉字 = 450 字节，必须 <= 255 字节文件名上限
    #[test]
    fn sanitize_cjk_respects_byte_limit() {
        let long: String = "汉".repeat(150);
        let out = sanitize(&long);
        assert!(out.len() <= 200, "截断后 {} 字节仍超限", out.len());
        assert!(!out.is_empty());
    }

    /// 非法字符替换与全符号名兜底
    #[test]
    fn sanitize_replaces_illegal_chars() {
        assert_eq!(sanitize("a/b:c*"), "a_b_c_");
        assert_eq!(sanitize("..."), "unknown");
    }
}

#[cfg(test)]
mod range_tests {
    use super::*;
    use serde_json::json;

    /// 解析为 (block, rev) 序列，断言更直白
    fn segs(s: &str) -> Vec<(Block, bool)> {
        parse_range(s)
            .unwrap()
            .segs
            .into_iter()
            .map(|g| (g.block, g.rev))
            .collect()
    }

    /// m1334 定稿语法：单段形态全覆盖（前 N/区间/到尾/锚/末尾/反转）
    #[test]
    fn parse_range_variants() {
        let r = parse_range;
        // 全部
        assert_eq!(r("0"), Ok(RangeSpec::default()));
        assert_eq!(r(""), Ok(RangeSpec::default()));
        assert_eq!(segs("*"), vec![(Block::All, false)]);
        assert_eq!(segs("^-$"), vec![(Block::All, false)]);
        // 前 N：裸 N 主推 + -N/^N/*N 等价形态
        assert_eq!(segs("10"), vec![(Block::Head(10), false)]);
        assert_eq!(segs("-10"), vec![(Block::Head(10), false)]);
        assert_eq!(segs("^10"), vec![(Block::Head(10), false)]);
        assert_eq!(segs("*10"), vec![(Block::Head(10), false)]);
        // 区间（`-` 唯一间隔符；`,` 不再是区间——breaking）
        assert_eq!(segs("10-30"), vec![(Block::Span(10, Some(30)), false)]);
        assert_eq!(
            segs("1,10"),
            vec![(Block::Head(1), false), (Block::Head(10), false)]
        );
        // 到尾：A- / A$ / A*
        assert_eq!(segs("10-"), vec![(Block::Span(10, None), false)]);
        assert_eq!(segs("10$"), vec![(Block::Span(10, None), false)]);
        assert_eq!(segs("10*"), vec![(Block::Span(10, None), false)]);
        // 单点锚：^ 首、$ 尾（= 反转前 1）
        assert_eq!(segs("^"), vec![(Block::Span(1, Some(1)), false)]);
        assert_eq!(segs("$"), vec![(Block::Head(1), true)]);
        // $N 末尾 N（= ~N）
        assert_eq!(segs("$20"), vec![(Block::Head(20), true)]);
        assert_eq!(segs("~20"), vec![(Block::Head(20), true)]);
        // `~` 双重反转 = 还原
        assert_eq!(segs("~~5"), vec![(Block::Head(5), false)]);
        // 多段书写序
        assert_eq!(
            segs("2-47,~30"),
            vec![(Block::Span(2, Some(47)), false), (Block::Head(30), true)]
        );
        // 非法：0 起点、终点小于起点、乱码、空段
        assert!(r("0-5").is_err());
        assert!(r("30-10").is_err());
        assert!(r("abc").is_err());
        assert!(r("10,").is_err());
        assert!(r("1,,2").is_err());
    }

    /// fetch_count：全体/到尾/`~` 反转=0（全量拉），否则各段右端最大
    #[test]
    fn fetch_count_multi_seg() {
        let fc = |s: &str| parse_range(s).unwrap().fetch_count();
        assert_eq!(fc("0"), 0);
        assert_eq!(fc("10-"), 0);
        assert_eq!(fc("~30"), 0); // 反转依赖总长
        assert_eq!(fc("$20"), 0);
        assert_eq!(fc("10-30"), 30);
        assert_eq!(fc("10"), 10);
        assert_eq!(fc("2-47,10"), 47); // 多段取右端最大
        assert_eq!(fc("*9,16*"), 0); // 含到尾段 → 全量
    }

    /// apply：段书写序=播放序、先写先得去重、`~` 反转块内升序
    #[test]
    fn apply_order_dedup_reverse() {
        // 用户场景 12：先放末尾 3 再放前 2
        let mut v: Vec<Value> = (1..=10).map(|i| json!(i)).collect();
        parse_range("$3,^2").unwrap().apply(&mut v);
        assert_eq!(
            v.iter().map(|x| x.as_i64().unwrap()).collect::<Vec<_>>(),
            vec![8, 9, 10, 1, 2]
        );
        // 用户场景 9：排除 10-15 = *9,16*
        let mut v: Vec<Value> = (1..=20).map(|i| json!(i)).collect();
        parse_range("*9,16*").unwrap().apply(&mut v);
        assert_eq!(
            v.iter().map(|x| x.as_i64().unwrap()).collect::<Vec<_>>(),
            (1..=9).chain(16..=20).collect::<Vec<_>>()
        );
        // 去重：重叠先写先得
        let mut v: Vec<Value> = (1..=10).map(|i| json!(i)).collect();
        parse_range("1-5,3-7").unwrap().apply(&mut v);
        assert_eq!(
            v.iter().map(|x| x.as_i64().unwrap()).collect::<Vec<_>>(),
            (1..=7).collect::<Vec<_>>()
        );
        // ~10 = 末尾 10 且正序
        let mut v: Vec<Value> = (1..=100).map(|i| json!(i)).collect();
        parse_range("~10").unwrap().apply(&mut v);
        assert_eq!(
            v.iter().map(|x| x.as_i64().unwrap()).collect::<Vec<_>>(),
            (91..=100).collect::<Vec<_>>()
        );
        // 单点 $ = 最后 1 首
        let mut v: Vec<Value> = (1..=5).map(|i| json!(i)).collect();
        parse_range("$").unwrap().apply(&mut v);
        assert_eq!(v, vec![json!(5)]);
        // 恒等 `*`：长度不变
        let mut v: Vec<Value> = (1..=6).map(|i| json!(i)).collect();
        parse_range("*").unwrap().apply(&mut v);
        assert_eq!(v.len(), 6);
        // 起点超长：截空不 panic
        let mut v2: Vec<Value> = (1..=5).map(|i| json!(i)).collect();
        parse_range("10-").unwrap().apply(&mut v2);
        assert!(v2.is_empty());
    }
}
