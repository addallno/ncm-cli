//! 歌词：多类型获取、多路径写入、yrc → ASS 转换
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::api::Ncm;

/// 歌词类型定义：内部名 -> (接口字段, 文件后缀, 中文说明)
pub const LRC_TYPES: [(&str, &str, &str, &str); 5] = [
    ("lrc", "lrc", "lrc", "源语言歌词"),
    ("tlyric", "tlyric", "tl.lrc", "翻译歌词"),
    ("romalrc", "romalrc", "rom.lrc", "罗马音歌词"),
    ("yrc", "yrc", "yrc", "逐词滚动歌词"),
    ("ass", "yrc", "ass", "逐词滚动(ASS)"),
];
pub const LRC_DEFAULT: &str = "lrc,tlyric,romalrc";

/// 解析 --lrcs：逗号/空格分隔、别名归一、去重；未知类型报错
pub fn parse_lrc_selection(text: &str) -> Result<Vec<&'static str>> {
    let mut wanted: Vec<&'static str> = Vec::new();
    for raw in text.split(|c: char| c == ',' || c.is_whitespace()) {
        let token = raw.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        let token = match token.as_str() {
            "tl" | "translate" => "tlyric",
            "roman" | "roma" => "romalrc",
            "word" | "rolling" => "yrc",
            other => other,
        };
        let Some(entry) = LRC_TYPES.iter().find(|(name, ..)| *name == token) else {
            let valid: Vec<&str> = LRC_TYPES.iter().map(|(n, ..)| *n).collect();
            bail!("未知歌词类型 \"{token}\"，可用: {}", valid.join(","));
        };
        if !wanted.contains(&entry.0) {
            wanted.push(entry.0);
        }
    }
    if wanted.is_empty() {
        bail!("--lrcs 至少指定一种类型");
    }
    Ok(wanted)
}

fn suffix_of(kind: &str) -> &'static str {
    LRC_TYPES
        .iter()
        .find(|(n, ..)| *n == kind)
        .map(|(_, _, suffix, _)| *suffix)
        .unwrap_or("lrc")
}

fn field_of(kind: &str) -> &'static str {
    LRC_TYPES
        .iter()
        .find(|(n, ..)| *n == kind)
        .map(|(_, field, _, _)| *field)
        .unwrap_or("lrc")
}

/// 拉取并筛选歌词；接口失败（网络耗尽/HTTP错误）上抛，不再静默丢弃
pub async fn fetch_lrcs(
    ncm: &Ncm,
    song_id: u64,
    wanted: &[&'static str],
) -> Result<HashMap<&'static str, String>> {
    let data = match ncm.lyric(song_id).await {
        Ok(d) => d,
        Err(e) => {
            // 限频/抖动常见：get_json 内层重试后仍失败，退避一次再试
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
            ncm.lyric(song_id)
                .await
                .with_context(|| format!("歌词接口失败(id={song_id}): {e}"))?
        }
    };
    let mut got = HashMap::new();
    for kind in wanted {
        let field = field_of(kind);
        let text = data[field]["lyric"].as_str().unwrap_or("").trim();
        let placeholder = matches!(text, "暂无歌词" | "纯音乐，请欣赏" | "纯音乐，请欣赏。");
        if !text.is_empty() && !placeholder {
            got.insert(*kind, text.to_string());
        }
    }
    Ok(got)
}

/// 选嵌入主歌词：按 lrc → tlyric → romalrc → yrc 固定优先级
/// （HashMap 遍历顺序随机，不能用 values().next()，否则可能嵌入翻译/罗马音）
pub fn pick_embed(got: &HashMap<&'static str, String>) -> Option<String> {
    ["lrc", "tlyric", "romalrc", "yrc"]
        .into_iter()
        .find_map(|k| got.get(k).cloned())
}

/// 把选中歌词写入每个目标目录（每类型独立文件），返回写出的路径
pub fn write_lrcs(
    got: &HashMap<&'static str, String>,
    base_path: &Path,
    lrc_dirs: &[PathBuf],
) -> Vec<PathBuf> {
    let mut written = Vec::new();
    let base_name = base_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".into());
    for dir in lrc_dirs {
        if let Err(e) = std::fs::create_dir_all(dir) {
            // 走 ui::fail：播放期经 sink 进 toast，不落滚动区打乱歌词栏（C3）
            crate::ui::fail(&format!("创建歌词目录失败 {}: {e}", dir.display()));
            continue;
        }
        for (kind, text) in got {
            let mut content = text.clone();
            if *kind == "ass" {
                content = yrc_to_ass(text);
                if content.trim().is_empty() {
                    continue;
                }
            }
            // 翻译/罗马音时间戳重钉到原文时间轴（接口常见全 0/整体偏移）
            if matches!(*kind, "tlyric" | "romalrc") {
                if let Some(orig) = got.get("lrc") {
                    content = rebase_timestamps(&content, orig);
                }
            }
            let path = dir.join(format!("{base_name}.{}", suffix_of(kind)));
            match std::fs::write(&path, format!("{}\n", content.trim_end())) {
                Ok(()) => written.push(path),
                Err(e) => crate::ui::fail(&format!("写入歌词失败 {}: {e}", path.display())),
            }
        }
    }
    written
}

/// yrc 逐词歌词 → 简易 ASS 字幕（逐行一条 Dialogue）
pub fn yrc_to_ass(yrc: &str) -> String {
    fn parse_ts(token: &str) -> Option<f64> {
        let t = token.trim_matches(|c| c == '[' || c == ']');
        if let Some((min, sec)) = t.split_once(':') {
            let min: f64 = min.parse().ok()?;
            let sec: f64 = sec.parse().ok()?;
            Some(min * 60.0 + sec)
        } else {
            // YRC 毫秒对 "起,止" 取起始；单毫秒 "1234" 整体解析
            let head = t.split(',').next().unwrap_or(t);
            head.parse::<u64>().ok().map(|ms| ms as f64 / 1000.0)
        }
    }

    let mut lines: Vec<(f64, Option<f64>, String)> = Vec::new();
    for raw in yrc.lines() {
        let stamps = extract_brackets(raw);
        if stamps.is_empty() {
            continue;
        }
        let mut text = strip_time_tags(raw);
        text = strip_k_tags(&text);
        // 真实 YRC 逐词标签 (起ms,止ms) 剥离，只留歌词文字
        text = strip_paren_tags(&text).trim().to_string();
        if text.is_empty() {
            continue;
        }
        // 真实 YRC 行首为 [起始ms,结束ms] 毫秒对；旧格式为 [mm:ss.xx] 单时间戳
        let (start, end) = if let Some((a, b)) = stamps[0].split_once(',') {
            (
                parse_ts(&format!("[{a}]")),
                b.parse::<u64>().ok().map(|ms| ms as f64 / 1000.0),
            )
        } else {
            (
                parse_ts(&format!("[{}]", stamps[0])),
                stamps.get(1).and_then(|s| parse_ts(&format!("[{s}]"))),
            )
        };
        if let Some(start) = start {
            lines.push((start, end, text));
        }
    }

    let mut events = String::new();
    for (i, (start, end, text)) in lines.iter().enumerate() {
        let stop = end.unwrap_or_else(|| lines.get(i + 1).map(|(s, ..)| *s).unwrap_or(start + 3.0));
        events.push_str(&format!(
            "Dialogue: 0,{},{},Default,,0,0,0,,{}\n",
            ass_time(*start),
            ass_time(stop),
            text
        ));
    }

    let header = "[Script Info]\nScriptType: v4.00+\nPlayResX: 1280\nPlayResY: 720\n\n\
        [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
        OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, \
        Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
        Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H7F000000,0,0,0,0,100,100,0,0,1,2,1,2,20,20,30,1\n\n\
        [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";
    format!("{header}{events}")
}

fn extract_brackets(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find('[') {
        let Some(end) = rest[start..].find(']') else {
            break;
        };
        let inner = &rest[start + 1..start + end];
        // 时间戳 mm:ss.xx 或 YRC 毫秒对 ms1,ms2
        if inner
            .chars()
            .all(|c| c.is_ascii_digit() || c == ':' || c == '.' || c == ',')
            && !inner.is_empty()
        {
            out.push(inner.to_string());
        }
        rest = &rest[start + end + 1..];
    }
    out
}

fn strip_time_tags(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(start) = rest.find('[') {
        let Some(end) = rest[start..].find(']') else {
            out.push_str(rest);
            return out;
        };
        // 标签前的正文先保留（YRC 中间可能夹时间标签）
        out.push_str(&rest[..start]);
        let inner = &rest[start + 1..start + end];
        if !(inner
            .chars()
            .all(|c| c.is_ascii_digit() || c == ':' || c == '.' || c == ',')
            && !inner.is_empty())
        {
            out.push('[');
            out.push_str(inner);
            out.push(']');
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

fn strip_k_tags(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('[') {
        let Some(end) = rest[start..].find(']') else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let inner = &rest[start + 1..start + end];
        if !(inner.starts_with("k:") || inner.starts_with("t:")) {
            out.push('[');
            out.push_str(inner);
            out.push(']');
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

/// 剥离 YRC 逐词时间标签 `(起ms,止ms)`
fn strip_paren_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('(') {
        let Some(end) = rest[start..].find(')') else {
            out.push_str(rest);
            break;
        };
        let inner = &rest[start + 1..start + end];
        let is_ms_pair = inner.split_once(',').is_some_and(|(a, b)| {
            !a.is_empty()
                && !b.is_empty()
                && a.chars().all(|c| c.is_ascii_digit())
                && b.chars().all(|c| c.is_ascii_digit())
        });
        if is_ms_pair {
            // 丢弃标签本身，保留标签前的正文
            out.push_str(&rest[..start]);
        } else {
            out.push_str(&rest[..start + end + 1]);
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

fn ass_time(seconds: f64) -> String {
    // 负时间戳（大 [offset:] / yrc 起始为负）截到 0：否则 % 60 出负数、
    // as u32 饱和成 0:00:-12.34 非法 ASS 时间码，该条 Dialogue 会被字幕端丢弃
    let seconds = seconds.max(0.0);
    let hours = (seconds / 3600.0).floor() as u32;
    let minutes = ((seconds % 3600.0) / 60.0).floor() as u32;
    let secs = seconds % 60.0;
    format!("{hours}:{minutes:02}:{secs:05.2}")
}

/// 解析 LRC 时间轴 → (秒, 文本) 列表（按时间升序，同一秒多行保持原序）
///
/// 支持 `[mm:ss.xx]` / `[mm:ss.xxx]` 多时间标签、`[mm:ss]`；
/// 过滤 `[ar:]` 等元数据行与空文本行
pub fn parse_lrc_timeline(text: &str) -> Vec<(f64, String)> {
    let mut out: Vec<(f64, String)> = Vec::new();
    // [offset:xx] 全局偏移（毫秒，正=歌词提前）：可能出现在任意行，先收集后统一应用
    let mut offset_ms: f64 = 0.0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let bytes = line.as_bytes();
        if bytes.first() != Some(&b'[') {
            continue;
        }
        // 收集行首连续的 [...] 时间标签；元数据（非时间）整体跳过
        let mut times: Vec<f64> = Vec::new();
        let mut rest = line;
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else { break };
            let tag = &rest[1..end];
            match parse_timestamp(tag) {
                Some(t) => times.push(t),
                None => {
                    if !times.is_empty() {
                        break; // 时间标签后跟 [ar:] 类元数据：以已收集的时间为准
                    }
                    times.clear();
                    break;
                }
            }
            rest = &rest[end + 1..];
        }
        if times.is_empty() {
            // 元数据行 [ti:..] 等跳过；[offset:xx] 收集为全局偏移
            if let Some(after) = line.strip_prefix("[offset:") {
                if let Some(end) = after.find(']') {
                    if let Ok(ms) = after[..end].trim().parse::<f64>() {
                        offset_ms = ms;
                    }
                }
            }
            continue;
        }
        let content = rest.trim();
        if content.is_empty() {
            continue;
        }
        for t in times {
            out.push((t, content.to_string()));
        }
    }
    // 应用全局偏移：t - offset/1000（正偏移歌词提前），下限 0 防负时间
    if offset_ms != 0.0 {
        let shift = offset_ms / 1000.0;
        for (t, _) in out.iter_mut() {
            *t = (*t - shift).max(0.0);
        }
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// 把译文行并入原文时间轴：译文插到同刻原文之后且**沿用原文时间戳**
/// （player::current_line 靠 `lines[i-1].0 == lines[i].0` 精确相等判配对）
///
/// 容错：先按时间戳匹配（偏差 ≤0.5s 对齐最近原文，覆盖 tlyric 精度/整体偏移）；
/// 若几乎全失败（匹配率 <20%）且行数与原文一致，按序配对兜底；
/// 仍找不到归属的译文行丢弃，避免错位成主行
pub fn merge_translation(
    orig: Vec<(f64, String)>,
    trans: Vec<(f64, String)>,
) -> Vec<(f64, String)> {
    if trans.is_empty() {
        return orig;
    }
    // 每个译文行找 |Δt| 最小且 ≤0.5s 的原文
    let match_idx = |t: f64, lines: &[(f64, String)]| -> Option<usize> {
        lines
            .iter()
            .enumerate()
            .filter(|(_, (ot, _))| (ot - t).abs() <= 0.5)
            .min_by(|a, b| {
                (a.1 .0 - t)
                    .abs()
                    .partial_cmp(&(b.1 .0 - t).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
    };
    let matched: Vec<(usize, f64, String)> = trans
        .iter()
        .filter_map(|(t, text)| match_idx(*t, &orig).map(|i| (i, *t, text.clone())))
        .collect();
    // ② 时间戳几乎全错位（如 tlyric 时间戳全为 0 或乱序）且行数一致 → 按序配对
    if matched.len() * 5 < trans.len() && orig.len() == trans.len() {
        let mut out = Vec::with_capacity(orig.len() * 2);
        for ((ts, otext), (_, ttext)) in orig.into_iter().zip(trans) {
            out.push((ts, otext));
            out.push((ts, ttext));
        }
        return out;
    }
    // ① 沿用原文时间戳，插到对应原文之后（后插不干扰先插的相邻判定）
    let mut out = orig;
    for (i, _t, text) in matched.into_iter().rev() {
        let ts = out[i].0;
        out.insert(i + 1, (ts, text));
    }
    out
}

/// /api/song/lyric 响应 → 播放时间轴（原文 + 同刻译文分行所需的成对条目）
pub fn timeline_from_lyric(v: &serde_json::Value) -> Vec<(f64, String)> {
    let Some(text) = v["lrc"]["lyric"].as_str() else {
        return Vec::new();
    };
    let mut lines = parse_lrc_timeline(text);
    if let Some(tl) = v["tlyric"]["lyric"].as_str() {
        lines = merge_translation(lines, parse_lrc_timeline(tl));
    }
    lines
}

/// 把译文/罗马音类歌词的时间戳重钉到原文时间轴。
/// 播放端 merge_translation 已容错（对齐/按序兜底），但导出文件若原样写出
/// 会带上接口的错位时间戳（网易 tlyric/romalrc 常见全 0 或整体偏移）
pub fn rebase_timestamps(trans: &str, orig: &str) -> String {
    let orig_l = parse_lrc_timeline(orig);
    let trans_l = parse_lrc_timeline(trans);
    if orig_l.is_empty() || trans_l.is_empty() {
        return trans.to_string();
    }
    // 与 merge_translation 相同的对齐：≤0.5s 取最近；几乎全失败且行数一致 → 按序
    let match_idx = |t: f64| -> Option<usize> {
        orig_l
            .iter()
            .enumerate()
            .filter(|(_, (ot, _))| (ot - t).abs() <= 0.5)
            .min_by(|a, b| {
                (a.1 .0 - t)
                    .abs()
                    .partial_cmp(&(b.1 .0 - t).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
    };
    let matched: Vec<Option<usize>> = trans_l.iter().map(|(t, _)| match_idx(*t)).collect();
    let n_ok = matched.iter().filter(|m| m.is_some()).count();
    let by_index = n_ok * 5 < trans_l.len() && orig_l.len() == trans_l.len();

    // 元数据行（[ti:] [offset:] 等非时间标签）原样保留在头部
    let mut out_lines: Vec<String> = Vec::new();
    for line in trans.lines() {
        let l = line.trim();
        let tag = l
            .starts_with('[')
            .then(|| l.find(']').map(|e| &l[1..e]))
            .flatten();
        if let Some(tag) = tag {
            if parse_timestamp(tag).is_none() {
                out_lines.push(l.to_string());
            }
        }
    }
    for (i, (t, text)) in trans_l.iter().enumerate() {
        let ts = match matched[i] {
            Some(oi) => orig_l[oi].0,
            None if by_index => orig_l[i].0,
            None => *t,
        };
        out_lines.push(format!("{}{}", fmt_ts(ts), text));
    }
    out_lines.join("\n")
}

/// 秒 → `[mm:ss.mmm]`
fn fmt_ts(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!(
        "[{:02}:{:02}.{:03}]",
        ms / 60_000,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// `[mm:ss]` / `[mm:ss.xx]` / `[mm:ss.xxx]` → 秒；非时间标签返回 None
fn parse_timestamp(tag: &str) -> Option<f64> {
    let (mm, ss) = tag.split_once(':')?;
    let m: f64 = mm.trim().parse().ok()?;
    let (sec, frac) = match ss.split_once('.') {
        Some((s, f)) => (s, Some(f)),
        None => (ss, None),
    };
    let s: f64 = sec.trim().parse().ok()?;
    let frac_v = match frac {
        Some(f) if !f.is_empty() => {
            let digits: String = f.chars().take(3).collect();
            let v: f64 = digits.parse().ok()?;
            let scale = 10f64.powi(digits.len() as i32);
            v / scale
        }
        _ => 0.0,
    };
    Some(m * 60.0 + s + frac_v)
}

#[cfg(test)]
mod timeline_tests {
    use super::*;

    #[test]
    fn parse_basic_lrc() {
        let lrc = "[ti:晴天]\n[ar:周杰伦]\n[00:00.00]前奏\n[00:12.50]故事的小黄花\n[00:17.300]从出生那年就飘着\n";
        let v = parse_lrc_timeline(lrc);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0], (0.0, "前奏".into()));
        assert_eq!(v[1], (12.5, "故事的小黄花".into()));
        assert_eq!(v[2], (17.3, "从出生那年就飘着".into()));
    }

    #[test]
    fn parse_multi_tag_and_sort() {
        let lrc = "[00:05.00][00:20.10]重复段\n[01:02]C\n";
        let v = parse_lrc_timeline(lrc);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0], (5.0, "重复段".into()));
        assert_eq!(v[1], (20.1, "重复段".into()));
        assert_eq!(v[2], (62.0, "C".into()));
    }

    #[test]
    fn parse_offset_tag_applied() {
        // [offset:500]（毫秒，正=歌词提前）→ 1.0 - 0.5 = 0.5
        let lrc = "[offset:500]\n[00:01]词\n";
        let v = parse_lrc_timeline(lrc);
        assert_eq!(v, vec![(0.5, "词".to_string())]);
    }

    /// 译文紧跟同刻原文之后且时间戳完全相等（player 配对判定依赖精确相等）
    #[test]
    fn merge_translation_pairs_same_timestamp() {
        let orig = vec![
            (8.272, "I been running".into()),
            (11.991, "Trippin over".into()),
        ];
        let trans = vec![(8.272, "大脑回旋".into()), (99.0, "孤儿译文".into())];
        let m = merge_translation(orig, trans);
        assert_eq!(
            m,
            vec![
                (8.272, "I been running".into()),
                (8.272, "大脑回旋".into()),
                (11.991, "Trippin over".into()),
            ],
            "同刻插入 + 无匹配译文丢弃"
        );
        // 时间戳精确相等 → player::current_line 可判成对
        assert_eq!(m[0].0, m[1].0);
    }

    /// tlyric 时间戳与原文有微小偏差（≤0.5s）时对齐到最近的原文时间戳
    #[test]
    fn merge_translation_snaps_slight_offset() {
        let orig = vec![(12.5, "原文".into())];
        let trans = vec![(12.9, "译文".into())];
        let m = merge_translation(orig, trans);
        assert_eq!(m, vec![(12.5, "原文".into()), (12.5, "译文".into())]);
    }

    /// tlyric 时间戳整体错位（全 >0.5s）但行数一致 → 按序配对兜底
    #[test]
    fn merge_translation_index_fallback_when_all_misaligned() {
        let orig = vec![(1.0, "A".into()), (5.0, "B".into()), (9.0, "C".into())];
        let trans = vec![(3.0, "甲".into()), (7.0, "乙".into()), (11.0, "丙".into())];
        let m = merge_translation(orig, trans);
        assert_eq!(
            m,
            vec![
                (1.0, "A".into()),
                (1.0, "甲".into()),
                (5.0, "B".into()),
                (5.0, "乙".into()),
                (9.0, "C".into()),
                (9.0, "丙".into()),
            ]
        );
    }

    /// 大部分可按时间戳匹配时不用按序兜底（避免孤儿译文错位成主行）
    #[test]
    fn merge_translation_prefers_timestamp_when_mostly_matched() {
        let orig = vec![(1.0, "A".into()), (5.0, "B".into()), (9.0, "C".into())];
        // 2/3 匹配，1 行孤儿
        let trans = vec![
            (1.1, "甲".into()),
            (5.05, "乙".into()),
            (99.0, "孤儿".into()),
        ];
        let m = merge_translation(orig, trans);
        assert_eq!(
            m,
            vec![
                (1.0, "A".into()),
                (1.0, "甲".into()),
                (5.0, "B".into()),
                (5.0, "乙".into()),
                (9.0, "C".into()),
            ],
            "孤儿译文丢弃，不按序错位"
        );
    }

    /// 无 tlyric 字段时按纯原文返回
    #[test]
    fn timeline_from_lyric_without_tlyric() {
        let v: serde_json::Value = serde_json::json!({"lrc": {"lyric": "[00:01]词\n"}});
        assert_eq!(timeline_from_lyric(&v), vec![(1.0, "词".into())]);
    }

    /// 有 tlyric 时译文并入成对
    #[test]
    fn timeline_from_lyric_merges_tlyric() {
        let v: serde_json::Value = serde_json::json!({
            "lrc": {"lyric": "[00:08.272]I been running\n[00:11.991]Trippin over\n"},
            "tlyric": {"lyric": "[by:x]\n[00:08.272]大脑回旋着\n"}
        });
        let lines = timeline_from_lyric(&v);
        assert_eq!(
            lines,
            vec![
                (8.272, "I been running".into()),
                (8.272, "大脑回旋着".into()),
                (11.991, "Trippin over".into()),
            ]
        );
    }

    /// lrc 缺失时返回空（不 panic）
    #[test]
    fn timeline_from_lyric_missing_lrc() {
        let v: serde_json::Value = serde_json::json!({"nolyric": true});
        assert!(timeline_from_lyric(&v).is_empty());
    }

    /// 重钉：译文微小偏差（≤0.5s）对齐到原文时间戳，毫秒格式输出
    #[test]
    fn rebase_snaps_slight_offset() {
        let orig = "[00:12.500]原文A\n[00:20.000]原文B";
        let trans = "[00:12.900]译文甲\n[00:20.050]译文乙";
        let out = rebase_timestamps(trans, orig);
        assert_eq!(out, "[00:12.500]译文甲\n[00:20.000]译文乙");
    }

    /// 重钉：元数据行原样保留在头部
    #[test]
    fn rebase_keeps_metadata_lines() {
        let orig = "[00:12.500]A";
        let trans = "[ti:x]\n[by:y]\n[00:12.900]译文";
        let out = rebase_timestamps(trans, orig);
        assert!(
            out.starts_with("[ti:x]\n[by:y]\n"),
            "元数据行应在头部: {out}"
        );
        assert!(out.contains("[00:12.500]译文"));
    }

    /// 重钉：时间戳全 0 的译文按序兜底到原文时间戳
    #[test]
    fn rebase_index_fallback_when_all_zero() {
        let orig = "[00:10.000]A\n[00:20.000]B";
        let trans = "[00:00.000]甲\n[00:00.000]乙";
        let out = rebase_timestamps(trans, orig);
        assert_eq!(out, "[00:10.000]甲\n[00:20.000]乙");
    }

    /// 重钉：原文缺失时原样返回（不构造错位文件）
    #[test]
    fn rebase_noop_without_orig() {
        let trans = "[ti:x]\n[00:12.900]译文";
        assert_eq!(rebase_timestamps(trans, ""), trans);
    }

    /// 嵌入优先级：lrc > tlyric > romalrc > yrc（HashMap 顺序无关）
    #[test]
    fn pick_embed_priority() {
        let mut got = HashMap::new();
        got.insert("yrc", "逐词".to_string());
        got.insert("tlyric", "翻译".to_string());
        got.insert("romalrc", "罗马音".to_string());
        got.insert("lrc", "源语言".to_string());
        assert_eq!(pick_embed(&got).as_deref(), Some("源语言"));
        got.remove("lrc");
        assert_eq!(pick_embed(&got).as_deref(), Some("翻译"));
        got.remove("tlyric");
        assert_eq!(pick_embed(&got).as_deref(), Some("罗马音"));
        got.remove("romalrc");
        assert_eq!(pick_embed(&got).as_deref(), Some("逐词"));
        got.remove("yrc");
        assert!(pick_embed(&got).is_none());
    }

    /// 真实网易 YRC 毫秒对格式 [起,止](起,止)词… 应产出非空 ASS
    #[test]
    fn yrc_ms_pair_to_ass() {
        let yrc = "[2360,6759](2360,2769)作词(2760,3639)人海\n[7000,9000](7000,9000)副歌\n";
        let ass = yrc_to_ass(yrc);
        assert!(ass.contains("Dialogue:"), "应产出 Dialogue 行: {ass}");
        assert!(ass.contains("作词人海"), "应保留歌词文本: {ass}");
        assert!(ass.contains("副歌"));
        // 起点 2360ms = 2.36s → ASS 时间 0:00:02.36
        assert!(ass.contains("0:00:02.36"), "起点换算: {ass}");
        // 止点 6759ms = 6.759s → 0:00:06.76（四舍五入到厘秒）
        assert!(ass.contains("0:00:06.76"), "止点换算: {ass}");
    }

    /// 单时间戳 yrc 行不越界（曾因 stamps[1] panic）
    #[test]
    fn yrc_single_stamp_no_panic() {
        let ass = yrc_to_ass("[00:10.00]孤行\n");
        assert!(ass.contains("孤行"));
    }
}
