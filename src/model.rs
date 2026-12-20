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
/// 段尾修饰（m1177 第一批）：`[search:词]` 内容过滤、`[dur:1h]` 时长截断，
/// 裸 `[...]` = 作用全部；先段选择与反转，再按书写序依次应用修饰。
/// breaking（m1334）：`,` 不再是区间分隔（旧 `10,30`=10到30 → 现=前10并前30）
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RangeSpec {
    segs: Vec<Seg>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Seg {
    block: Block,
    rev: bool,
    /// 段尾修饰符（书写序；apply 在段选择+反转后依次过滤）
    mods: Vec<Modifier>,
}

/// 选举修饰符（m1177 第一批：`[search:]` 内容过滤、`[dur:]` 时长预算）
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Modifier {
    /// 关键词 AND 匹配（解析时已小写）：歌名+歌手+专辑子串
    Search(Vec<String>),
    /// 时长预算（秒）：按播放序累计，未达预算即收（末首可越界、保底 1 首）
    Dur(u64),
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
            // 段尾修饰（m1177）：段选择+反转后按书写序过滤，再去重并集
            if !seg.mods.is_empty() {
                idx = mod_reduce(idx, songs, &seg.mods);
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
/// 段以 `,` 分隔按书写序拼接（bracket-aware，`[search:a,b]` 内逗号不切）；
/// 段内 `N`/`-N`/`^N`/`*N` 前 N、`A-B` 区间、`A*`/`A-`/`A$` 到尾、
/// `*` 全部、`^`/`$` 单点、`$N` 末尾 N、`~块` 反转、段尾 `[...]` 修饰（m1177）
pub fn parse_range(s: &str) -> std::result::Result<RangeSpec, String> {
    let whole = s.trim();
    if whole.is_empty() || whole == "0" {
        return Ok(RangeSpec::default()); // 0/空=全部（旧语义兼容）
    }
    let mut segs = Vec::new();
    for part in split_segs(whole) {
        segs.push(parse_seg(part.trim(), whole)?);
    }
    Ok(RangeSpec { segs })
}

/// bracket-aware 逗号切分：`[` `]` 深度为 0 时才切（修饰符内逗号归段内）
fn split_segs(whole: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    for (i, c) in whole.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&whole[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&whole[start..]);
    parts
}

/// 单段解析；`whole` 用于错误文案回显用户原始输入。
/// 顺序：`~` 反转前缀 → 段尾 `[...]` 修饰 → 段体（段体空且有修饰 = 裸修饰作用全部）
fn parse_seg(p: &str, whole: &str) -> std::result::Result<Seg, String> {
    let bad = || -> String {
        format!(
            "无效段落 {whole:?}：须为 N / A-B / A* / ^ / $ / $N 或 ~块反转，\
             逗号分多段（如 2-47,~30、*9,16*），段尾可加 [search:词] / [dur:1h]"
        )
    };
    // `~` 反转前缀（m1336：`!` 有逻辑非歧义弃用；A/E 字母端点不采用）；
    // 循环剥离支持 `~~` 双重反转（还原）
    let mut rev = false;
    let mut p = p;
    while let Some(rest) = p.strip_prefix('~') {
        rev = !rev;
        p = rest.trim();
    }
    // 段尾 [修饰符]（m1177 第一批）：`2-47[search:live]`、裸 `[search:live]`=全部
    let (body, mods) = strip_trailing_mods(p, whole)?;
    if body.is_empty() {
        return if mods.is_empty() {
            Err(bad()) // 空段：`10,` / `1,,2` / 仅 `~`
        } else {
            Ok(Seg {
                block: Block::All,
                rev,
                mods,
            })
        };
    }
    let (block, rev) = parse_block(body, rev, whole)?;
    Ok(Seg { block, rev, mods })
}

/// 剥离段尾连续 `[...]` 修饰组（书写序还原）；`whole` 仅用于错误回显
fn strip_trailing_mods<'a>(
    p: &'a str,
    whole: &str,
) -> std::result::Result<(&'a str, Vec<Modifier>), String> {
    let mut p = p.trim();
    if !p.contains('[') && !p.ends_with(']') {
        return Ok((p, Vec::new())); // 快路径：无修饰
    }
    let mut mods = Vec::new();
    while p.ends_with(']') {
        let open = p
            .rfind('[')
            .ok_or_else(|| format!("无效段落 {whole:?}：多余的 ]"))?;
        let inner = &p[open + 1..p.len() - 1];
        mods.push(parse_mod(inner)?);
        p = p[..open].trim();
    }
    if p.contains('[') {
        return Err(format!("无效修饰符 {whole:?}：[...] 未闭合"));
    }
    mods.reverse(); // 剥离自尾部逆序 → 还原书写序
    Ok((p, mods))
}

/// 解析单个修饰组内容：`名:值`（search / dur）
fn parse_mod(inner: &str) -> std::result::Result<Modifier, String> {
    let (name, val) = inner.split_once(':').ok_or_else(|| {
        format!("无效修饰符 {inner:?}：须为 名:值 形式（如 [search:live]、[dur:1h30m]）")
    })?;
    match name.trim() {
        "search" => {
            let terms: Vec<String> = val.split_whitespace().map(|t| t.to_lowercase()).collect();
            if terms.is_empty() {
                return Err("search 修饰缺少关键词".into());
            }
            Ok(Modifier::Search(terms))
        }
        "dur" => Ok(Modifier::Dur(parse_duration(val)?)),
        other => Err(format!(
            "未知修饰符 {other:?}：支持 search:关键词 / dur:时长"
        )),
    }
}

/// 时长解析：`1h30m`/`90m`/`45s` 正整数 + h/m/s 单位组合，返回秒
fn parse_duration(val: &str) -> std::result::Result<u64, String> {
    let err = || -> String {
        format!("无效时长 {val:?}：须为正整数 + h/m/s 单位组合（如 1h30m、90m、45s）")
    };
    let mut total: u64 = 0;
    let mut num = String::new();
    let mut any = false;
    for c in val.trim().chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else if matches!(c, 'h' | 'm' | 's') {
            let n: u64 = num.parse().map_err(|_| err())?;
            num.clear();
            total += n * match c {
                'h' => 3600,
                'm' => 60,
                _ => 1,
            };
            any = true;
        } else {
            return Err(err());
        }
    }
    if !num.is_empty() || !any || total == 0 {
        return Err(err()); // 尾部裸数字 / 空 / 非正
    }
    Ok(total)
}

/// 段体解析（不含 `~` 与修饰符）：返回 (块, 生效后的 rev)
fn parse_block(p: &str, rev: bool, whole: &str) -> std::result::Result<(Block, bool), String> {
    let bad = || -> String {
        format!(
            "无效段落 {whole:?}：须为 N / A-B / A* / ^ / $ / $N 或 ~块反转，\
             逗号分多段（如 2-47,~30、*9,16*），段尾可加 [search:词] / [dur:1h]"
        )
    };
    // 全部 / 单点锚
    if p == "*" || p == "^-$" {
        return Ok((Block::All, rev));
    }
    if p == "^" {
        return Ok((Block::Span(1, Some(1)), rev));
    }
    if p == "$" {
        // 最后 1 首 = 反转(前1)
        return Ok((Block::Head(1), !rev));
    }
    // `$N` 末尾 N（锚点速记 = `~N`）
    if let Some(rest) = p.strip_prefix('$') {
        let n = parse_idx(rest).ok_or_else(bad)?;
        return Ok((Block::Head(n), !rev));
    }
    // `-N` 前 N（clap 会把 "-10" 当值传入）
    if let Some(rest) = p.strip_prefix('-') {
        let n: usize = rest.trim().parse().map_err(|_| bad())?;
        return Ok((if n == 0 { Block::All } else { Block::Head(n) }, rev));
    }
    // `^N` / `*N` 前 N
    if let Some(rest) = p.strip_prefix(['^', '*']) {
        let n = parse_idx(rest).ok_or_else(bad)?;
        return Ok((Block::Head(n), rev));
    }
    // 裸 `N` 前 N（m1200 主推形态）
    if let Ok(n) = p.parse::<usize>() {
        return Ok((if n == 0 { Block::All } else { Block::Head(n) }, rev));
    }
    // `A-B` / `A-` / `A-$` 区间（`-` 为唯一区间分隔）
    if let Some((a_s, b_s)) = p.split_once('-') {
        let a = parse_idx(a_s).ok_or_else(bad)?;
        let b_s = b_s.trim();
        if b_s.is_empty() || b_s == "$" {
            return Ok((Block::Span(a, None), rev));
        }
        let b = parse_idx(b_s).ok_or_else(bad)?;
        if b < a {
            return Err(format!("段落终点 {b} 小于起点 {a}"));
        }
        return Ok((Block::Span(a, Some(b)), rev));
    }
    // `A*` / `A$` 到尾
    if let Some((a_s, b_s)) = p.split_once('*').or_else(|| p.split_once('$')) {
        if b_s.trim().is_empty() {
            let a = parse_idx(a_s).ok_or_else(bad)?;
            return Ok((Block::Span(a, None), rev));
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

/// 对索引序列依次应用修饰（m1177 核心）：search=AND 子串过滤保留原序、
/// dur=按序累计预算截断。`idx` 为 1-based 原始下标（段选择+反转后传入）
pub fn mod_reduce(mut idx: Vec<usize>, songs: &[Value], mods: &[Modifier]) -> Vec<usize> {
    for m in mods {
        match m {
            Modifier::Search(terms) => idx.retain(|&i| matches_terms(&songs[i - 1], terms)),
            Modifier::Dur(sec) => {
                let budget = sec.saturating_mul(1000); // 秒 → 毫秒
                let mut acc = 0u64;
                let mut keep = 0usize;
                for &i in &idx {
                    if acc >= budget {
                        break; // 未达预算才收：末首可越界、首首必收（保底 ≥1）
                    }
                    acc += dur_ms(&songs[i - 1]);
                    keep += 1;
                }
                idx.truncate(keep);
            }
        }
    }
    idx
}

/// 提取字符串中全部 `[...]` 修饰组（`-d` 选择器用：先于 token 切分提取，
/// 括号内可含空格/逗号）；返回（去修饰串, 修饰符书写序）
pub fn extract_mods(s: &str) -> Result<(String, Vec<Modifier>), String> {
    if !s.contains('[') {
        return Ok((s.to_string(), Vec::new())); // 快路径：无修饰
    }
    let mut out = String::with_capacity(s.len());
    let mut mods = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find('[') {
        let Some(rel_end) = rest[start..].find(']') else {
            return Err(format!("无效修饰符 {s:?}：[...] 未闭合"));
        };
        let end = start + rel_end;
        out.push_str(&rest[..start]);
        mods.push(parse_mod(&rest[start + 1..end])?);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Ok((out, mods))
}

/// 歌名+歌手+专辑拼小写 haystack，全部关键词 AND 命中（字段间以 \u{1} 隔断防串词）
fn matches_terms(v: &Value, terms: &[String]) -> bool {
    let mut hay = String::new();
    if let Some(s) = v["name"].as_str() {
        hay.push_str(&s.to_lowercase());
        hay.push('\u{1}');
    }
    for key in ["ar", "artists"] {
        if let Some(arr) = v[key].as_array() {
            for a in arr {
                if let Some(s) = a["name"].as_str() {
                    hay.push_str(&s.to_lowercase());
                    hay.push('\u{1}');
                }
            }
        }
    }
    for key in ["al", "album"] {
        if let Some(s) = v[key]["name"].as_str() {
            hay.push_str(&s.to_lowercase());
        }
    }
    terms.iter().all(|t| hay.contains(t.as_str()))
}

/// 曲长毫秒：`dt` 优先、`duration` 兼容，缺失按 0
fn dur_ms(v: &Value) -> u64 {
    v["dt"]
        .as_u64()
        .or_else(|| v["duration"].as_u64())
        .unwrap_or(0)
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

    /// 造曲：name/ar/al/dt 齐全的典型歌单元素
    fn song(name: &str, artist: &str, ms: u64) -> Value {
        json!({"name": name, "ar": [{"name": artist}], "al": {"name": "合辑"}, "dt": ms})
    }

    fn names(v: &[Value]) -> Vec<&str> {
        v.iter().map(|x| x["name"].as_str().unwrap()).collect()
    }

    /// m1177 修饰符解析：段尾附着 / 裸修饰 / `~` 组合 / 多段各带各的 / 括号内逗号
    #[test]
    fn parse_range_modifiers() {
        let r = parse_range;
        // 段尾附着 + 书写序还原（先 search 后 dur）
        let rs = r("1-10[search:a b][dur:30m]").unwrap();
        assert_eq!(rs.segs[0].block, Block::Span(1, Some(10)));
        assert_eq!(
            rs.segs[0].mods,
            vec![
                Modifier::Search(vec!["a".into(), "b".into()]),
                Modifier::Dur(1800)
            ]
        );
        // 裸修饰 = 作用全部
        let rs = r("[dur:1h]").unwrap();
        assert_eq!(rs.segs[0].block, Block::All);
        assert_eq!(rs.segs[0].mods, vec![Modifier::Dur(3600)]);
        // `~` + 段尾修饰：反转属段语义，修饰后应用
        let rs = r("~20[search:x]").unwrap();
        assert_eq!(rs.segs[0].block, Block::Head(20));
        assert!(rs.segs[0].rev);
        // 多段各带各的 + 括号内逗号不切段
        let rs = r("1-5[search:a,b],~3[dur:2m]").unwrap();
        assert_eq!(rs.segs.len(), 2);
        assert_eq!(rs.segs[0].mods, vec![Modifier::Search(vec!["a,b".into()])]);
        assert_eq!(rs.segs[1].mods, vec![Modifier::Dur(120)]);
        // 无修饰回归
        assert_eq!(segs("2-47,~30").len(), 2);
        assert!(segs("10")[0].0 == Block::Head(10));
        // 错误路径
        assert!(r("10[search:x").is_err()); // 未闭合
        assert!(r("[foo:1]").is_err()); // 未知修饰符
        assert!(r("[dur:xx]").is_err()); // 非法时长
        assert!(r("[dur:0s]").is_err()); // 非正时长
        assert!(r("[dur:1 h]").is_err()); // 时长含空格
        assert!(r("[search:]").is_err()); // 空关键词
        assert!(r("[search]").is_err()); // 缺冒号
        assert!(r("10]").is_err()); // 多余 ]
        assert!(r("1,,2").is_err()); // 空段回归
    }

    /// m1177 apply：search 过滤（顺序保留/AND/大小写/字段覆盖）与 dur 预算截断
    #[test]
    fn apply_search_and_dur() {
        let mk = || -> Vec<Value> {
            vec![
                song("晴天", "周杰伦", 40_000),
                song("Live版", "张三", 40_000),
                song("夜曲", "周杰伦", 40_000),
                song("live life", "李四", 40_000),
            ]
        };
        // search：命中子集、原序保留、大小写不敏感、歌名字段
        let mut v = mk();
        parse_range("[search:live]").unwrap().apply(&mut v);
        assert_eq!(names(&v), ["Live版", "live life"]);
        let mut v = mk();
        parse_range("[search:LIVE]").unwrap().apply(&mut v);
        assert_eq!(v.len(), 2);
        // 多词 AND：Live版（名 live + 手 张）命中，live life 无 张
        let mut v = mk();
        parse_range("[search:live 张]").unwrap().apply(&mut v);
        assert_eq!(names(&v), ["Live版"]);
        // 歌手字段
        let mut v = mk();
        parse_range("[search:周杰伦]").unwrap().apply(&mut v);
        assert_eq!(names(&v), ["晴天", "夜曲"]);
        // 专辑字段
        let mut v = mk();
        parse_range("[search:合辑]").unwrap().apply(&mut v);
        assert_eq!(v.len(), 4);
        // dur：60s 预算收 2 首（40+40 越界即止，第 3 首 acc=80≥60 不收）
        let mut v = mk();
        parse_range("[dur:1m]").unwrap().apply(&mut v);
        assert_eq!(names(&v), ["晴天", "Live版"]);
        // 保底 ≥1 首：预算小于单首时长也收首首
        let mut v = mk();
        parse_range("[dur:1s]").unwrap().apply(&mut v);
        assert_eq!(names(&v), ["晴天"]);
        // 段级：先选 1-2 段再过滤
        let mut v = mk();
        parse_range("1-2[search:live]").unwrap().apply(&mut v);
        assert_eq!(names(&v), ["Live版"]);
        // 段级 dur 与反转组合：末 3 首正序里取预算 80s → 2 首
        let mut v = mk();
        parse_range("~3[dur:1m20s]").unwrap().apply(&mut v);
        assert_eq!(names(&v), ["Live版", "夜曲"]);
        // 滤空不 panic、结果为空
        let mut v = mk();
        parse_range("[search:zzz不存在]").unwrap().apply(&mut v);
        assert!(v.is_empty());
    }

    /// m1177 fetch_count：修饰不超块右端（段级过滤只需块内数据），裸修饰=全量
    #[test]
    fn fetch_count_with_mods() {
        let fc = |s: &str| parse_range(s).unwrap().fetch_count();
        assert_eq!(fc("2-47[search:x]"), 47);
        assert_eq!(fc("10[dur:1h]"), 10);
        assert_eq!(fc("[search:x]"), 0); // 裸 = Block::All → 全量
        assert_eq!(fc("1-5[search:a],~3"), 0); // 含反转段 → 全量
    }
}
