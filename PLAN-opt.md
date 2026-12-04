# 全面优化与 bug 修复实施计划（TODO #21）

来源：4 个 explore subagent 并行调查（A=guard 热路径 / B=歌词 overlay / C=下载搜索 / D=全仓 bug 巡检）。
原则：先低风险高收益、play 核心谨慎、每批三绿+commit、全中文注释、勿新 crate。

## 批次 1 — D 的 P0/P1 bug 修复（最安全，先落地）
1. `main.rs:4898` guard 续喂 append 失败即 return → 改 fails 计数（复用 4401-4413 模式）或 item 回插 pending 前端 + continue（防 guard 静默全功能失效+丢曲）
2. `main.rs:4744-4792` 暂停保鲜无上界（skip(pos-3) 到队尾含当前曲）→ 窗口 `hi=(pos+2).min(count)` + 过滤 `i==cur`（对齐播放中 4698-4705）
3. `api.rs:128` `unwrap_or(Value::Null)` → 解析失败返回 Err（带 HTTP 状态+body 前 N 字节）
4. `ui.rs:407-430` table widths 索引防御 `take(widths.len())`（唯一 panic 类）
5. `source.rs:16/23` 锁 `unwrap()` → `unwrap_or_else(into_inner)`（全项目唯一不统一处）
6. `lrc.rs:299` ass_time 负时间 `max(0.0)`；`lrc.rs:130` 写失败 `ui::fail`
7. `config.rs:200` 描述 high→exhigh；`default_quality` 走 126 行同款白名单校验，非法 warn+回默认

## 批次 2 — 保鲜 TTL+批量（复杂度数量级唯一真降阶，A P0-1/P0-2）
- 保鲜取址加时间戳（`PlaySrc::Url` 带 fetched_at 或旁路 `HashMap<u64,Instant>`）：age<5min 直接 Same
- 窗口周期 60s→300s；snapshot `skip(lo).take(w)`（P2-6）
- 取址批量：`player_url(&[u64]` 底层本收数组）或复用 `fetch_urls` sem=8 并发
- 消灭重复取址（窗口期同曲刷 10-40 次、暂停轮 Θ(n) 串行饱和 76s>60s）

## 批次 3 — guard 常态 IPC 降连 + 退避 + 超时（A P1-3/P1-4/P2-5）
- pos/count/pause 三连接合并单连接（先例 `ipc_add_volume` player.rs:505）
- repair_fails 指数退避 2s→4s→…封顶 30s；详情日志只在 (n_del,n_add) 变化时打
- feed 续入 `fetch_row` timeout(6s)、`lyric` timeout(4s) + `join!` 并发（防 guard 无限冻结）
- `radio_songs` timeout(10s)
- （可选进阶）复用 overlay observe 常驻连接 + watch channel → 常态零 IPC（改动大，后议）

## 批次 4 — 下载路径 P0（C 报告）
- `download.rs:127` flac 整文件读 → 42 字节头读（300首省 ~12GB IO）
- skip-existing 判定提到 fetch_row 前（重复下载 1-4 RTT→O(1) stat）
- probe_link 合并单次 Range（省 1 RTT/首）
- `info/play -n` limit 下沉（O(全量)→O(n) 唯一阶数级）+ player_url 批量 + song_detail buffered 并发
- 歌词+封面与下载 `tokio::join!`；buffer_unordered 内同步文件 IO 包 spawn_blocking
- run_batch 目标 id 去重（HashSet 保序）

## 批次 5 — play overlay 热路径（B 只改 3 处，谨慎）
- time-pos 热路径（20-60 次/s）：去双读锁、去 String clone（改索引/借用）、spawn_backfill 移 last_sec 分支
- print_row 帧级缓存（term 宽缓存、truncate 内联、is_terminal 入口判一次）
- CANVAS 锁外构建 + mirror try_lock 失败入队下帧补打

## 批次 6 — 低风险杂项（C P1/P2 + D P3，按需）
- report 5 轮遍历→单轮；search 多 type join_all；pick_items O(k²)→HashSet
- Spinner join→Condvar；config OnceLock；进度回调 150ms 节流
- main.rs:3185 overlay handle abort 对称；fm_trash spawn push 进 quick
- is_loves_playlist 改按 id 比对；config 损坏 warn 一次

## 明确不动（调查结论：已是优/有注释理由）
- playlist_set_diff（O(n) 双 HashMap+测试覆盖）、歌词二分、锁序（无环、Send 编译期证明）、
  mirror try_lock 失败丢行（防死锁有意）、log SINK 中毒静默（不传染 panic）、
  dispatch_quick_reqs 空请求路径、`fetch_urls` expect 信号量、hits/track_ids/pos 边界校验
