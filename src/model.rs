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
/// `-n` 段落选举（sed 语义，m1200）：start=0-based 起点、count=长度（None=到末尾）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeSpec {
    pub start: usize,
    pub count: Option<usize>,
}

impl Default for RangeSpec {
    /// `0`/空 = 全部（-n 旧语义「0 为全部」兼容）
    fn default() -> Self {
        Self {
            start: 0,
            count: None,
        }
    }
}

impl RangeSpec {
    /// resolve 阶段需拉取的条数：0=全量（全部/到末尾），否则 start+count
    pub fn fetch_count(self) -> usize {
        match self.count {
            None => 0, // 到末尾：全量拉，本地 skip start
            Some(c) => self.start + c,
        }
    }
    /// 对完整列表就地截取：先去头 start、再截 count——在原始列表获取之后、
    /// shuffle 等模式处理之前调用（m1200：先选段再模式化，否则随机无意义）
    pub fn apply(self, songs: &mut Vec<Value>) {
        if self.start > 0 {
            let n = self.start.min(songs.len());
            songs.drain(..n);
        }
        if let Some(c) = self.count {
            songs.truncate(c);
        }
    }
}

/// 解析 `-n` 值（clap value_parser）：
/// - `0`/空 → 全部；`N` 或 `-N` → 前 N 首（1-based）
/// - `A-B` / `A,B` → 第 A 到 B 首（sed 语义，含端）
/// - `A-` / `A,` → 第 A 首到末尾
pub fn parse_range(s: &str) -> std::result::Result<RangeSpec, String> {
    let bad = || format!("无效段落 {s:?}，须为 N / A-B / A,B / A-（如 10、2,30、10-）");
    let s = s.trim();
    if s.is_empty() || s == "0" {
        return Ok(RangeSpec::default());
    }
    // 前 N：`-10`（clap `-n -10` 会把 "-10" 当值传入）
    if let Some(rest) = s.strip_prefix('-') {
        let n: usize = rest.trim().parse().map_err(|_| bad())?;
        return if n == 0 {
            Ok(RangeSpec::default())
        } else {
            Ok(RangeSpec {
                start: 0,
                count: Some(n),
            })
        };
    }
    if let Ok(n) = s.parse::<usize>() {
        return if n == 0 {
            Ok(RangeSpec::default())
        } else {
            Ok(RangeSpec {
                start: 0,
                count: Some(n),
            })
        };
    }
    // A-B / A,B / A- / A,
    let sep = if s.contains('-') {
        '-'
    } else if s.contains(',') {
        ','
    } else {
        return Err(bad());
    };
    let (a_s, b_s) = s.split_once(sep).ok_or_else(bad)?;
    let a: usize = a_s.trim().parse().map_err(|_| bad())?;
    if a == 0 {
        return Err("段落从 1 开始（如 1、1,10、10-）".to_string());
    }
    if b_s.trim().is_empty() {
        return Ok(RangeSpec {
            start: a - 1,
            count: None,
        });
    }
    let b: usize = b_s.trim().parse().map_err(|_| bad())?;
    if b < a {
        return Err(format!("段落终点 {b} 小于起点 {a}"));
    }
    Ok(RangeSpec {
        start: a - 1,
        count: Some(b - a + 1),
    })
}

pub async fn resolve_target(
    ncm: &Ncm,
    target: &str,
    prefer_artist: bool,
    limit: usize, // >0 时歌单拉取先截 id（play -n 下沉；单曲/下载传 0 全量）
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

    /// -n 段落选举（m1200 sed 语义）：N/-N 前 N、A-B/A,B 含端段、A-/A, 到末尾
    #[test]
    fn parse_range_variants() {
        let r = parse_range;
        // 全部
        assert_eq!(r("0"), Ok(RangeSpec::default()));
        assert_eq!(r(""), Ok(RangeSpec::default()));
        // 前 N（含 -N 形态）
        assert_eq!(
            r("10"),
            Ok(RangeSpec {
                start: 0,
                count: Some(10)
            })
        );
        assert_eq!(
            r("-10"),
            Ok(RangeSpec {
                start: 0,
                count: Some(10)
            })
        );
        // 第 A 到 B（- 与 , 两种写法，sed 含端）
        assert_eq!(
            r("10-30"),
            Ok(RangeSpec {
                start: 9,
                count: Some(21)
            })
        );
        assert_eq!(
            r("10,30"),
            Ok(RangeSpec {
                start: 9,
                count: Some(21)
            })
        );
        assert_eq!(
            r("1,10"),
            Ok(RangeSpec {
                start: 0,
                count: Some(10)
            })
        );
        // 到末尾
        assert_eq!(
            r("10-"),
            Ok(RangeSpec {
                start: 9,
                count: None
            })
        );
        assert_eq!(
            r("10,"),
            Ok(RangeSpec {
                start: 9,
                count: None
            })
        );
        // 非法：0 起点、终点小于起点、乱码
        assert!(r("0-5").is_err());
        assert!(r("30-10").is_err());
        assert!(r("abc").is_err());
        // fetch_count：全部/到末尾=0（全量拉）、段落=start+count
        assert_eq!(RangeSpec::default().fetch_count(), 0);
        assert_eq!(r("10-").unwrap().fetch_count(), 0);
        assert_eq!(r("10-30").unwrap().fetch_count(), 30);
        // apply：先去头再截尾
        let mut v: Vec<Value> = (1..=100).map(|i| json!(i)).collect();
        r("10-30").unwrap().apply(&mut v);
        assert_eq!(v.len(), 21);
        assert_eq!(v[0], json!(10));
        assert_eq!(v[20], json!(30));
        let mut v2: Vec<Value> = (1..=5).map(|i| json!(i)).collect();
        r("10-").unwrap().apply(&mut v2); // 起点超长：截空不 panic
        assert!(v2.is_empty());
    }
}
