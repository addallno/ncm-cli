# PLAN — 播放期输出路由 + 防拼行（C3/C4/C6bc/C15）

> 来源：TODO C3/C4/C6/C15（m0216 反馈 + fqdt 45 号教训）。一步一验，全过三绿后中文 commit push。

## 背景与现状

- 播放 overlay（stderr）：行1 状态栏（含右侧 2s toast/FEEDBACK）+ 行2 歌词 + 行3 译文（可选）。
- 快捷下载 `quick_download`：先 `clear_overlay_rows()` 再走 `ui::step/fail` 输出进**滚动区**——歌词栏被清、输出与 overlay 抢行（C4 痛点）。
- 播放期错误（快捷下载失败等）走滚动区散落，不进 toast（C3）。
- `log.rs` `-v` 镜像 `eprintln!` 与 stdout spinner/Live 单行进度并发 → 拼行双行残留（C15，fqdt 45 号）。
- C6b：`concurrent()` 已禁 Live/Spinner（ui.rs live()/Spinner::start 均检查）——待实测确认后标完成。

## 设计

### 1. C15 — 动态行解耦 `ui::detach_line()`
- `ui.rs` 新增 `pub fn detach_line()`：TTY 下 `\r\x1b[K` 擦掉当前 stdout 动态行（即 clear_cur_line 导出，语义=「后续 stderr 输出前先解绑进度行」）。
- `log.rs` stderr 镜像写入前调用 `ui::detach_line()`：日志行固化进历史，spinner/Live 下一帧在新光标位重画，不拼行。

### 2. C3/C4/C6c — 播放期输出统一走 overlay（sink 分流）
- `ui.rs` 新增全局 sink：`type Sink = Arc<dyn Fn(&str, bool) + Send + Sync>`（msg, is_fail），`set_sink()/clear_sink()`。
  - `step/ok/skip/info` → sink(msg, false)
  - `fail` → sink(msg, true)
  - 无 sink 时行为不变（滚动区路径）。
- `player.rs` 新增：
  - `static PROCESS: Mutex<Option<String>>` + `PROCESS_DIRTY`——**常驻第三行**（歌词/译文之下，OVERLAY_ROWS 深度 +1），无 TTL、被下一条覆盖，overlay 退出时清。
  - `pub fn install_ui_sink()`：`ui::set_sink(|msg, is_fail| if is_fail { toast(msg) } else { process_line(msg) })`——错误进 toast（状态栏 2s），过程进第三行。
  - `print_row` 渲染时 PROCESS 有值 → 追加画过程行（dim 前缀 `↓`）。
  - overlay_loop 退出（OVERLAY_ALIVE=false）→ `ui::clear_sink()`。
- `quick_download`：删 `clear_overlay_rows()` 预清（sink 接管后不再进滚动区）；成功收据改 `toast("✓ 已下载 · label")`（C6c：结果走 status bar，不用 download 同款滚动区消息）；下载管线 `DownloadArgs.quiet=false` 不变——step/ok/fail 由 sink 分流。
- 安装点：播放分支 spawn overlay 前 `player::install_ui_sink()`（仅播放路径，非播放命令不受影响）。

### 3. C6b — 验证后标完成
- 实测并发下载（-j>1）：无 spinner/Live 残留、结果行完整 → `[x]`。

### 4. 验收（一步一验）
1. `cargo fmt --check` / `cargo clippy -- -D warnings` / `cargo test` 三绿。
2. 无 `-v` 运行：零日志行；`-v` 下模拟进度期日志（跑带进度的下载）：无拼行。
3. 播放冒烟（本地 mpv）：按快捷下载键 → 第三行出现「快捷下载 · …」、歌词不被清；下载失败 → 状态栏 toast ×…；播放退出后 sink 移除、下载命令输出照旧。
4. 非播放 `ncm download` 输出与改前一致（回归）。

---

# PLAN-117 — `[]` 块修饰族第一批（[search:] + [dur:]）

> 来源：TODO 117（2026-12-19 拍板：`[search:]` -r/-d 双域 + `[dur:]` 时长预算）。
> 一步一验，三绿后中文 commit push → 发版链（攒版含 OC-38）。

1. **model.rs 修饰符解析**：`Modifier{Search(Vec<String>), Dur(u64 秒)}` + `parse_duration`（h/m/s 复合如 `1h30m`，须为正）+ `strip_trailing_mods`（段尾 `[...]` 剥离，未闭合/未知修饰符/非法时长中文报错）+ `parse_range` 逗号切分改 bracket-aware（`[search:a,b]` 不被切开）。
   验收：新解析单测绿（合法形态 + 4 类错误）。
2. **model.rs 过滤核心**：`pub fn mod_reduce(idx, songs, mods)`（search=多词 AND 子串、haystack=歌名+歌手+专辑小写；dur=按序累计 `acc_ms < budget*1000` 才收，保底 ≥1 首）+ `RangeSpec::apply` 段级接入（idx 构建+`~` 反转后、去重并集前按书写序应用）；`fetch_count` 不需改（修饰不超块右端）。
   验收：apply/fetch 新单测绿（段级过滤、顺序、去重互作用、`2-47[search:x]` fetch=47）。
3. **main.rs `-d` 双域**：`pick_items` 先 `model::extract_mods`（整串提取全部 `[...]` 组，提在 token 切分前 → 括号内可含空格/逗号）→ 选择后 `mod_reduce` 应用 → 滤空 `bail!("修饰后无匹配结果")`。
   验收：main.rs 新单测绿（`all[search:x]`、`3[...]`、空格关键词、滤空报错、无修饰回归）。
4. **文档**：-r flag doc 追加修饰符提法（≤1 行风格随现状）、README `-r` 表下补修饰符说明 + `-d` 行提及、Description 有 range 段则同步。
   验收：help 五路冒烟 + 管道零转义 + 错误路径冒烟（`-r '[search:x'` 未闭合中文短名）。
5. **三绿 + 实弹冒烟**：`cargo test`/`clippy -D warnings`/`fmt --check`；实开播 `-r '[search:晴天]'` 队列数=匹配数、`-r '[dur:1m]'` 首数与时长合预算、`-d 'all[search:zzz不存在]'` 干净报错零下载。
6. **commit push → 发版链**：bump 0.4.22 → tag → CI → Deploy → 远端 `--version`。

---

# PLAN-106 第一批 — 两轴模式审计真 bug/重复/文案（B1+B2/B3/B4/R1/R2/R7/B6）

> 来源：TODO 106（2026-12-19 subagent 审计）。一步一验，三绿后中文 commit push → **攒版不发**（B5/B7 需拍板后另批）。

1. **player.rs R1/R2/B6/B4**：`Cycle::supports_shuffle()`（effective_shuffle 与 S 键拒绝共用）；`PlayState::wraps_around()` 从 props 同源派生；S 键文案按 cycle 区分（心动/单曲循环各一句）；`apply_play_mode` 失败 `log::warn`。
   验收：`supports_shuffle_truth_table`（4 态×2shuffle）、`wraps_around_matches_legacy_near_end`（8 组合恒等）单测绿。
2. **player.rs B1 发信号**：`NavCmd::HeartSwitch{entering: bool}`；Tab 跨心动边界（进入/切出）push + notify。
   验收：编译过、Tab 四态循环回归。
3. **main.rs B1+B2 stash**：启动 `heart_stash` Arc + 心动启动 pending→stash（原 clear）；guard 签名+两处 spawn 传参；seen 扩展含 stash；消费臂 entering=stash.append(pending) / leaving=clear 推荐+stash 恢复（锁序恒 pending→stash）。
   验收：实弹 `play list.17618659828 -T heart` → `[nav] 启动心动：暂存 822 首`；script pty 四 Tab → 进入/退出心动 stash/restore 各一行日志。
4. **main.rs B3 respawn**：`apply_state_to_args(&mut args, play_state())` 纯函数（剔三属性重推，仅 is_mpv），respawn 循环每次 spawn 前调用。
   验收：`apply_state_to_args_replaces_three_props`（幂等/心动/单曲三态）绿。
5. **main.rs R2 near_end**：改用 `st.wraps_around()`。
   验收：8 组合等价单测绿（步骤 1）。
6. **config.rs R7**：play.mode 帮助改两轴新语法（旧值注明兼容）。
   验收：`ncm config` 帮助冒烟 + 三绿。
7. **三绿 + commit push（不发版）**。
   验收：fmt --check / clippy -D warnings / test 101 passed 0 failed。

## 第二批（2026-12-23 拍板：B5=ncm 接管回卷、B7=达量即停）

8. **player.rs B5**：`PlayState::edge_wrap()`（仅纯顺序 false）+ 按键线程 `<` 队首/`>` 队尾回卷臂（`playlist-play-index`，qlen>1 守卫）。
   验收：`edge_wrap_only_pure_sequential_is_false` 8 组合绿；实弹 `▶ 1→0（回卷）`/`◀ 0→1（回卷）`。
9. **main.rs B7**：guard `started` 计数 + pos 变化处达量 quit（USER_QUIT 置位防 respawn）。
   实弹：`达量 -n 3：已开始第 4 首，退出` exit=0。
10. **三绿 + commit push（攒版不发）**。
    验收：fmt/clippy/test 102 passed 0 failed。

## 第三批（2026-12-23：R3/R4 去重 + D2/D7/D9 低成本项）

11. **player.rs R3**：`PlayState::enters_shuffle(before)` 合一 Tab/S ShuffleTail 触发判据。
    验收：`enters_shuffle_only_on_false_to_true` 8×8 迁移矩阵绿。
12. **main.rs R4**：`shuffle_slice`（启动入队）+ `shuffle_pair`（ShuffleTail 双数组，短 b 越界守卫）。
    验收：`shuffle_pair_keeps_parallel_sync_and_short_b_guard`、`shuffle_slice_is_permutation` 绿。
13. **D2/D7/D9**：心动校验文案统一、启动 `模式 {name}` 行、`<`/`>` 改 `ipc_get_many([pos, count])` 同源 mpv 实况。
    验收：冒烟 `模式  列表循环` + `▶ 1→0（回卷）`（mcount=2 窗口期 D9 实证）+ `◀ 0→2（回卷）`。
14. **结论记录**：B8/R5/D1/D3/D4/D5/D6 关闭（理由入 TODO）、R6/D8 留待、B7 快速按键漏计限制记录。
    验收：三绿 105 passed 0 failed。

## 120（2026-12-24：回退/回卷播过期链 403 修复）

1. **Phase 1 根因**：git 实锤 `a1ebe31`（回退跳转同步刷链）被 `14bd9f3` m1191（直跳免刷新+删 Goto）移除；复现=回卷到窗口外目标零 refresh 调用；用户设备 403 实况。验收：`git log -S 回退跳转` + 复现日志。
2. **共享时间戳表**：`url_fetched` guard 局部 → `Arc<Mutex<HashMap>`（guard 参数、refresh_entry TTL 读写、SPAWN1/SPAWN2 创建点）。验收：cargo check。
3. **link_fresh + 按键分派**：`player::link_fresh`（TTL 300s 同源）；`<`/`>` 算 target 后 fresh 直跳 / miss push `NavCmd::Goto`。验收：`link_fresh_matches_ttl_boundary` 绿。
4. **guard Goto 分支**：恒 refresh_entry → playlist-play-index → feedback_clear_hold → navigated 自唤醒。验收：cargo check。
5. **开播初期不回归**：guard 启动全量入队曲 or_insert(now) + feed 续入写 map（防 map 空走 Goto 撞首轮重活 34s）。验收：实弹开播 42s 回退直跳。
6. **三绿 + 实弹两路径**：直跳（开播回退/回卷）+ Goto（TTL 过期回退），全程零 403。验收：106 passed / Failed to open=0。
