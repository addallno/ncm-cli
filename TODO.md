# ncm-rs TODO — 要求与任务总录

> 自 `~/.config/opencode/TODO.md` 合并（2026-12-12，用户要求 TODO 落在项目仓库）。`OC-` 前缀保留来源追溯；今后 ncm-rs 待办只写本文件，新条目从 100 起编号。
> 状态：`[ ]` 未开始 / `[-]` 进行中 / `[x]` 已完成（后缀 ✅ 版本号）。

## C. 待办

111. `[ ]` **长跑内存膨胀 / Termux 后台熄屏 OOM（m1217 用户原话「在长时间的播放中也就是一个进程跑了很久之后，似乎它会出现内存占用很大的问题，这我还没有监测到，但是因为它是跑在一个安卓的termax上，所以当我跑完很久之后，而我把t max挂后台或者熄屏时，那么似乎它就会因为oom整个进程都会被杀掉整个终端」）**：审计无界增长点——每首歌生命周期（URL/歌词/封面/PCM 缓存）、pending/队列、guard 循环累积、tokio 任务与线程泄漏、日志缓冲、mpv 属性观察注册；Termux 特有=挂后台 wakelock/被 lmkd 杀（杀整个终端=进程组）。产出=嫌疑清单（文件:行号+增长机制+估算速率）与可落地的封顶/回收方案；可能需用户实地 `dumpsys meminfo`/RSS 曲线佐证。

110. `[ ]` **Termux 随机播放 20-100 首无报错退出审计（m1217 用户原话「在某些特殊的设备上，可能是因为环境的问题, ncm 首先它无法长时间的运行，比如它可能播放个四五十首或者20来首或者100来首，就是随机的时候，它可能就会莫名其妙退出了，不带任何报错」）**：先例=OC-31（mpv 回卷 403 全 broken→mpv idle 退出→ncm 跟退）、OC-28（平板「被截断播放莫名退出」）。审计方向：①mpv 退出→ncm 跟退全链路（哪些情况 ncm 静默 return 0）；②随机模式特有路径（洗牌尾部重建/ShuffleTail/near_end 预热对随机的覆盖）；③panic 打在 alternate screen 恢复后不可见（「不带任何报错」强嫌疑）+ 是否有 panic hook；④全 broken 队列终止条件；⑤信号/环境（Termux 熄屏、stdin EOF）。产出=退出路径全表+每条的可见性（有无日志）；实地考察需用户提供 run.log 尾段与复现步骤。

109. `[x]` ✅ v0.4.17 **help/output 按 HELP-DESIGN 重设计（m1217 用户原话「你需要参照当前项目下的help design md来重新设计一下最近新添加的help和output条目的输出内容你同样也可以参照原本项目有的help output. 比如我输入-T 而缺失了mode，它显示的却是一个长名dash dash mode，而不是我输入的短名这一开始让我感到有些奇怪。其次, 我想我要说的应该都在这个设计文档中有提及」）**：实锤复现 `ncm play list.x -T` → clap 原生 `error: a value is required for '--mode <MODE>' but none was supplied` + `For more information, try '--help'.`——违设计文档四处：①报错 flag 形态与用户输入短名不一致（应显 `-T`，母版 §5.6 报错与 help/输入拼写一致照抄能跑）；②`<MODE>` 大写占位符违母版 §2.5 m0108 小写硬约束（同病 `-n <RANGE>` 及历史 FILE/STR/URL/NAME/ARGS）；③`error:` 前缀非 AGENTS 8.3 `  err `；④尾行教 help 违母版 §2.2。修=手写 clap 错误渲染（`try_parse` + render_parse_error：按 kind 中文模板、arg 短名化、err 前缀、删教 help 尾行、Usage 行保留）+ value_name 全量小写化 + 全量审计最近新增 help/output 条目（-T/-n doc、心动 bail、guard 日志、Tab 拒绝文案、-T 无效值 parser msg）对照 HELP-DESIGN checklist；改后五路冒烟+错误路径冒烟；同步 ncm HELP-DESIGN.md「clap 兜底」条目。**收据**：`src/main.rs` value_name 全小写（FILE/STR/URL/NAME/MODE/RANGE/CMD/ARGS/名或ID→小写 + 无 value_name 字段补 n/types/quality/key/名或id 等占位）+ `subcommand_value_name="command"`（Cli 顶层+Playlist/Config/Info 变体）+ `try_parse` 接 `help::report_parse_error`；`src/help.rs` 新增 report_parse_error/strip_ansi/find_arg/arg_display/shorten_tokens/humanize_parse_error（kind 中文分支：缺值/取值无效/未知参数带 suggestion/缺必填/未知子命令，删 For more information，Usage→`  用法: `）+ 4 单测；`cargo test` **91 passed 0 failed**、clippy 0、fmt 过、build 绿；错误路径冒烟五路全过（`  err  -T <mode> 缺少取值` exit=2 / `-n <range> 取值无效：abc（无效段落…）` / quality 可选列表 / `未知参数 --moed，是否想输入 --mode`+用法 / 缺必填+用法）；help 五路+管道 `grep -c $'\x1b'`=0+全量 help 输出无大写占位；HELP-DESIGN.md「clap 兜底」条目改述为手写渲染+checklist 加错误路径冒烟项

105. `[ ]` **`-n` 选项改段落选举（sed 语义，m1200 用户原话「把它改成可用于选举范围…比如播放它的前10个就写成-10或者1,10，播放第10到第30个就写成10-30或者10,30也就是sed语义，播放10个之后的所有就是10-或其他」）**：语法=`N`（前 N 个）/`A,B`（A 到 B，含端）/`A-`（A 到末尾），1-based；**操作时机=获取原始列表之后、处理（shuffle 等模式）之前**——先截取再随机/模式化，否则无意义（用户原话「我应该在随机播放前选取拉取列表当中的第N个数目，然后再对这n个数目的列表进行随机播放或者其他模式，否则它就是无意义的」）。查 -n 现语义（arg 定义、消费点）→ 设计解析函数+单测 → 接入列表获取后处理前。
106. `[ ]` **两轴模式六配对实现自查（m1200「对于现在设置的这两个模式六种配对，似乎实现的代码并不够彻底，我感觉到似乎有一些好像是重复的是功能，但实际上他们是不一样的」）**：自查 Cycle 4 态 × shuffle bool 全组合在各消费点（mpv props、near_end、Heart 分流、ShuffleTail 触发、S 键提示、-T 解析、guard 续取/漫游行为）的实现一致性——找出「看似重复实不同」与「看似相同实重复」的代码路径，列差异矩阵修正。
107. `[x]` ✅ **心动模式正确重做（m1200「现在设计的心动模式表现的行为就跟随机播放是一样的，这是不对的。你应该深入去挖掘网易云音乐的心动模式的实现逻辑…只能在听我喜欢列表时开启，并且会根据我选择播放的第一首歌进行不同偏向设置的大数据算法推荐，也就是可以设置类似于heart[:id/key]的方式，key只从我喜欢的音乐列表中去搜索」）**：①research 网易云心动模式真实 API/行为（websearch+抓包资料）；②限定=仅我喜欢列表可开（其他歌单开 Heart 给提示或自动切）；③首歌偏向推荐（基于当前曲 id 的推荐接口，非随机）；④`heart[:id/key]` 语法=key 只在我喜欢列表内搜索定位起始曲；⑤现状为何像随机（查 intelligence 分流是否实际回退私人FM/接口失效）。（v0.4.15 `38eb504`+`65fef8e`+chore `605eec1`，run 49797425431 check/build/release 绿、资产 gzip-ok 字节 `8945bb6e`；根因=缺 playlistId code=-1 静默回退私人FM，探针实测正确参数；遗留：Deploy 失败=远端设备离线 SSH refused，待上线 `gh run rerun 49797425431 --failed -R addallno/ncm-cli` 或手动 scp；guard 续入端到端待长播验证；冒烟四路全过）
108. `[ ]` **自主发掘其他问题（m1200「还有一些其他问题，你可以先自己发掘一下」）**：调查 105-107 过程中发现的 bug/不一致一并记录此处再修。

104. `[x]` ✅ **喜欢/取消喜欢提速 + 加载提示（m1198 用户原话「同时希望能加快添加喜欢或删去喜欢以及需要有提示而不是让用户一直等待疑惑他是否有接收到命令,比如显示一个toast，并设置为progress形式,使用brill盲文正在加载提示」）**：两诉求——①提速 like/unlike API；②按键后即时反馈：toast 用 progress 形式（braille 盲文 ⠋⠙⠹ 旋转动画）持续显示到 API 返回，替代当前「按了没反应等结果」的疑惑。调查：l 键处理链（player.rs 按键分支 → main.rs quick_tasks 快捷任务/like API 调用）、现有 toast（2s TTL 静态）与 ui::step spinner（⢿⡿ 已有 braille 动画）机制、like 请求耗时构成（单 API？串行？）。方案候选：按键瞬间先出 progress toast → API 返回后替换为成功/失败反馈（♥/×）；提速=去串行/去多余等待。（v0.4.14 `e035919`+chore `c8de28a`，run 49090772665 success、字节对 44cf43ed、远端 ncm 0.4.14；braille 动画⠋⠙⠹轮转+NAV 即时唤醒+ProgressGuard 自动清，冒烟 like/unlike 双 ok like.log 留痕）

103. `[x]` ✅ **加快「读取播放队列」取址开播速度（m1195「我希望你能加快读取播放队列，也就是取指时的速度」；m1196 拍板「不止应该从超时入手，更应该从底层代码进行优化入手或者大改」）**：现状=启动 fetch_urls 并发 8、分批 prefetch=6 首**取完才 spawn mpv**（感知=全批最慢首 12-20s+）；单首 fetch_row 为 lossless→官方→VIP→mirror→第三方串行（级级网络往返）。**定稿方案（三条）**：①首首优先开播（架构）= batching 下 prefetch=6→1，第 1 首取到即 spawn mpv 出声，其余进 pending 由 guard 续取流水线（`while pos+8>count`，0.4.9 #29 已有）边播边取——启动提示文案随改；②fetch_row 并行竞速（底层）= wanted_flac 时官方 player_url 与 resolve_lossless（内部三源 select_all）同时发、**先回且完整者赢（select，drop 另一路）**、先回不完整则等另一路、都不完整走 VIP/mirror 兜底（官方从 `row.is_null()` 块内提出统一处理，块条件改 `row_incomplete`）；③fetch_urls Semaphore 8→16（非 batching 全量取场景受益）。验证=冒烟对比启动到 `[mpv] spawn` 日志耗时。（v0.4.13 `91635be`+chore `21a7175`，run 49087187806 success、字节对 2613c82e、远端 ncm 0.4.13；首首开播启动→spawn 12-20s+→5s、guard count 1→8）

102. `[x]` ✅ **播放中歌词行/进度条偶发不显示（m1193 用户原话「有些时候播放一首歌时只显示歌名而不显示歌词，进度条有时候也会完全不显示」）**：两症状——①歌名在、歌词行缺失（有歌词的歌偶发）；②状态栏进度条（时间+bar）偶发整段不渲染。调查方向：overlay 歌词行渲染链（observe time-pos → current_line → sub_body，last_line/last_sig 缓存与清屏竞争）、进度条数据源（cur_t/dur 来自 observe，dur=None 或 t=None 时 meta 分支）、切曲 pending_pos/time-pos 归零确认挂起（apply_track_change 未触发）、直跳后 observe 事件丢失。先读渲染代码找「歌名在而歌词/进度条不在」的分支，再 pty 长跑复现。（v0.4.12 `50e0fa5`+chore `eb3764e`，run 49083857487 success、字节对 b6e3ad97、远端 ncm 0.4.12；根因=dur=None 竞态+歌词 4s 超时不重试，冒烟 t 有 bar 无=0 帧）

101. `[x]` ✅ **上下曲切换延迟优化（m1191 用户原话「我希望你仍然可以改进和加快上下曲切换的速度，按理来说它本来是可以做到很快的」）**：历史 OC-2 已修一轮（b15d8c2 NAV_NOTIFY 即唤醒 guard，探针从 ~4s → ~1.2s），用户仍嫌慢、期望亚秒级即时。调查方向：① guard 主循环 sleep/周期（唤醒后仍等下一轮？）；② NavCmd::Goto 消费点到 mpv playlist-next IPC 的链路耗时；③ feedback 即时 vs pos 实际推进的差值分解（探针计时：按键 → nav 唤醒 → mpv 执行 → guard 读到新 pos 四个时间戳）；④ mpv 侧 next 响应本身。验收 = 探针 pty 实测切曲全链 <500ms。**已修复发版 v0.4.11**（2026-12-12：根因=切曲经 nav 队列等 guard 消费，guard 单轮开播初期全量保鲜/续喂串行取址数十秒，探针实测按键后 6s+ 无 nav goto；修=①< > 按键线程直跳 playlist-play-index（±1 恒在保鲜窗口免刷新，与原 guard 窗口内路径等价）②navs 前移到对账/保鲜前、洗牌轮自唤醒 ③删 NavCmd::Goto 死代码；探针三按键连贯 0→1→2→1 间隔=按键间隔、歌名行即时同步；commit `14bd9f3`+chore `1023417`，run 48995681935 success、85 passed+clippy 0、字节对 229d1697、远端 `ncm 0.4.11`）。

100. `[x]` ✅ **播放模式两轴重构：cycle × shuffle，heart 归入 cycle（m1187-m1190 四轮拍板）**：用户原话「divide the mode into two part, like enable-cycle and enable-shuffle…使用-T覆盖初始，可以使用","指定两个不同的设置，同时提供两个快捷键分别控制」「And set HeartMode into another new mode, binding a new key.」「把HeartMode归入Cycle类」「heart的设计冲突了」。**拍板定稿**：① cycle 4 态 = 顺序/列表循环/单曲循环/**心动**（heart 是内容源混在六模式单序列里=冲突根源，归入 cycle 第 4 态即解）；② shuffle 2 态独立键 **`S`**（小写 s 透传 mpv screenshot 不能占）；③ **心动时忽略 shuffle**（intelligence 流自带随机性；按 S 提示「心动模式下随机无效」，shuffle 态保留不生效）；④ Tab = cycle 循环键（顺序→列表循环→单曲循环→心动→…）；⑤ `-T cycle值,shuffle值` 逗号两段（如 `-T list-loop,shuffle`、`-T heart`），**旧六值兼容映射**（sequential→(序,false)/shuffle→(序,true)/random-loop→(列表环,true)/…），config play.mode 同规则；⑥ 洗牌行为不变（mpv shuffle 恒 no #26、off→on 洗牌尾部 ShuffleTail、on→off 不回滚与旧行为一致）；⑦ mpv props 两轴下发：loop-file 仅单曲、loop-playlist=inf 仅列表循环（含+随机）、shuffle 恒 no。**改动面**：player.rs（PlayMode→两轴状态+next/key/parse/props+S 键）、main.rs（-T/config 解析、feed Heart 分流 main.rs:5243、guard near_end 回卷条件、Tab 分支）、help（改前必读 HELP-DESIGN.md）、单测同步。**验收**：三绿+pty 冒烟 Tab 四态回绕/S 开关/心动按 S 提示/IPC 属性对。版本 0.4.10（兼容旧值非 breaking）。**已发版 v0.4.10**（2026-12-12：commit `ba7f8eb` + chore `64ab30c`，run 48993350068 全绿，85 passed +5 新单测、clippy 0；冒烟 IPC loop-playlist=inf/shuffle=no、Tab/S 反馈帧与 key 日志序列全对；gzip -t 过、字节对 63bb4f81、远端 `ncm 0.4.10`）。

OC-38. `[ ]` **播放中升级二进制不重启 = 修复不生效（用户误判「一定失败」，m1185 实锤）**：0.4.9 部署 14:20，但播放进程是前夜 23:49 启动的 0.4.8（跑 14h51m），屏幕失败全是旧行为；改进候选 = ncm 启动/常驻时检测 `~/cmd/ncm` mtime 比自身新 → 底行 toast「有新版本，重启后生效」（一次性提示即可，勿刷屏）。

OC-28. `[ ]` **播放模式设备兼容性差**；**追加（m76 拍板）**：另一台平板「经常容易更容易的。被截断播放，然后莫名退出」+ 新 bug「某些时候ctrl加c无法退出强制」（RawGuard 关 ISIG 后 Ctrl+C 走键盘字节 b'\x03'——某些时候键盘循环失效则无法退出，疑 stdin 线程卡死/EOF）

## D. 已完成存档

OC-B1. `[x]` **toast 状态源改读 mpv IPC**（m0120）：observe speed/volume/mute/fullscreen → property-change 统一 toast；pty E2E 实测 `倍速 1.5×` / `♪ 音量 114%` / `静音` 全出现 ✓（c6cee87）

OC-B2. `[x]` **本批提交**（c6cee87 已推：player.rs observe 扩展、main.rs version、README intro、ci.yml Deploy、PLAN.md 队列）

OC-1. `[x]` **对账大幅重写**（m0242，4864bb2 已交付：playlist_set_diff 集合差+count 守门+状态机简化+单测改写，探针全链路过；待用户 100-500 首测试 sign 后随批发版 0.4.1）：现行为四症——①没错却一声不吭直接换（URL 文本当标识误判）②错了使劲报错又不换（desynced 短路卡死）③错了不吭声（unclass 静默放行）④没错却说错且不换（URL 刷新差异误报）。根因=用「URL 文本全等」对账，而 URL 每次刷新都变，非稳定标识；新思路=**曲 id 序列做真值**（filename 解析 id）+ 操作自证/低频抽检替代每轮全量 + 简化状态机（修复失败 N 次明确告知而非无限报错）；吸收性能 #11（guard 每 2s 全量拉 playlist）与 C1 快路径；重写 classify_playlist_diff + 单测

OC-2. `[x]` **BUG：按键切曲延迟/丢步**（m0216，b15d8c2 已修复：NAV_NOTIFY 即唤醒 guard，探针复测双 > 全生效 ~1.2s；随 0.4.1 发版）：探针复现=`>` feedback 秒出但 pos 0→1 延迟 ~4s（guard sleep 2s+全量对账）；亚秒连按读旧 pos 丢步；已改 player.rs NAV_NOTIFY push 即唤醒 + main.rs guard select 等 notify——待三绿+探针复测

OC-3. `[x]` ✅ **所有错误信息进 toast 栏**（本批实现+实测：sink 分流 fail→toast，播放期 mpv stderr/下载错误均进 toast 黄字 `× …`，日志 [toast] 记录；非播放期 fail 走滚动区原路径不变）——原：（m0216，用户此前要求过未实现）：错误不再散落滚动区，统一走 toast 栏

OC-4. `[x]` ✅ **播放快捷下载与歌词栏冲突 → 新开常驻第三行**（本批实现+pty 实测：`快捷下载 · 蓝色天空`/`取址 · 蓝色天空` 进块底第三行 PROCESS 槽、歌词块持续滚动未被打断，d 键（stdin raw 单字节）触发）——原：（m0216）：播放 overlay 现为状态栏行1+歌词底行；快捷下载等过程输出改到**常驻第三行**，不与歌词栏互相覆盖

OC-5. `[x]` **运行日志 ncm.run.log**（m0245 扩展，4864bb2 已交付：全事件接线+探针验证含 insert-at 判定链；用户 100-500 首测试依据此日志「给出 sign」）：`~/.config/ncm/ncm.run.log`，用户将以 100-500 首大规模测试「给出 sign」，日志须为定位问题而设计：带毫秒时间戳+级别+组件 tag；必记事件=所有 toast 文案、对账轮关键数据（count/expect/修复动作/复读验证失败详情）、mpv stderr 过滤行、IPC 失败/重连、下载 skip/fail；不记逐轮心跳防爆量；启动超限归档；std Mutex<File> 无新 crate、不阻塞播放热路径

OC-6. `[x]` ✅ **UI b/c/d 全部完成**（本批：b=SharedLive 聚合器 `1/4 首 ·进度条` 单行实测 -j 4；c=d 下载过程行进第三行+失败进 toast 实测；d=收据 `→ {output}` 随 4864bb2）——原：（m0211 前反馈）：b) 并发下载时 process line/spinner 全静默→共享单行进度；c) 播放中按 d 下载改 status bar/toast（与 3/4 合并实现）；d) download 完成收据显示存储目录

OC-7. `[x]` **性能审阅修复**（m0211，#10 已完成随本批：like_batch ≤3 逐首/>3 按 op 分组+失败回退；剩微优化项按原决定不动）：#10 like_batch 逐曲 API（≤3 首逐条保 toast / 大批量分组提交）、#1 守卫 O(n²)→HashSet（并入对账重写）；微优化项不动；修完三绿 ——【关账：#10 like_batch/#1 守卫均已修完随本批发版（0.4.6 起三绿），微优化项按原决定不动】

OC-8. `[x]` **mpv 快捷键覆盖实测**（m0120，mpv 0.37 实测 /tmp/mpv-keys2.py + mpv-key1.py + man mpv 权威表）：**x/v 无默认绑定→无需 ncm 接管**；`<`/`>`=playlist-prev/next 但 ncm 已接管（保鲜）✓；s/S=screenshot（no-video 无效）、w/e/E/c/b/z/n/f/l/L/r/u/T/F8 无绑定；BACKSPACE=速度复位、[ ] { }=速度∓10%/halve/double（单键复测 speed 1→0.909/1.1/0.5/2.0 实证）、*=vol+2、m=mute、SPACE/p=pause、q=quit、LEFT/RIGHT=seek∓5s、UP/DOWN=seek±1min（UP 超时长→EOF 退出实测证实）、PGUP/PGDWN=章节（无章节无感）Shift=±10min；结论：mpv 默认键与 ncm 无冲突

OC-9. `[x]` ✅ **help 信息大幅整改**（m0225/m0114/m0119-m0125；手写两层 src/help.rs + 64 处 doc 去括号单行化 + Subcommands 段标题 + EPIPE/中文对齐/管道零转义，五路冒烟+三绿 78 passed，ncm-rs/HELP-DESIGN.md 已重写；合并候选记 C14）：「参考或者直接按照 fqdt/HELP-DESIGN.md 和其他 md 来设计」——ncm-rs 根目录已有 `HELP-DESIGN.md`（母版裁剪），当前 help 仍是 clap 默认布局；按该规范重写顶层/子命令/flag/示例，三绿后随批发版

OC-11. `[x]` ✅ **预估 size 与实际严重偏差**（73da33c：quality_est_br 均码 0.9M，103.7→预估48.6 vs 实测47.8）——原：（m0112）：预估 103.7 MB、实际 47.8 MB（约 2.2 倍）——查 bitrate×时长 预估公式与 hires FLAC 实际码率差异，修正预估口径

OC-12. `[x]` ✅ **FM API 复查**（调查结论+修复）：端点 `/v1/radio/get` 本身正确（私人漫游 mode 选择）；FAMILIAR=熟悉模式体感近心动是算法预期；**心动模式是另一条** `/playmode/intelligence/list`。修复：默认 mode 改 DEFAULT、新增 CLASSIC（同端点空 mode 经典私人FM）；CLASSIC/DEFAULT 实测均出曲；三绿 78 passed——原：（m0112）：切到 Familiar 后「很像心动模式的感觉」——复查 recommend -t fm / 漫游所用端点是否误用了心动模式（personal_fm）类接口，再找正确 API

OC-13. `[x]` ✅ **正常输出保持静默 except -v**（m0112/m0116/m0121：默认日志只落盘、不打印产出位置；`-v/--verbose` 全局开关 = stderr 镜像 + 打印日志位置，log.rs set_console 实现，实测 version -v 见「日志 → 路径」、无 -v 零日志行）

OC-14. `[x]` ✅ **help 顶层子命令合并**（已执行 387561e：删 daily/whoami，login 无参实测等价，顶层 13 命令）——原分析：（m0125）：按 HELP-DESIGN §5.5 判定标准审视 15 个顶层命令——候选：daily≡recommend -t daily（删除并入，breaking）、whoami 并入 login（fqdt login --check 先例）；等用户拍板后执行。优先级尾行**不加**（m0125 拍板）

OC-15. `[x]` ✅ **进度期间输出防拼行**（本批实现+实测：log.rs 镜像按 overlay_alive 分流——非播放 detach_line 擦行后 eprintln、播放 mirror_above_overlay 插歌词上方；`-v` 播放实测日志行 `[K` 独立成行歌词块继续重画，lrc.rs eprintln 改 ui::fail；全仓 eprintln 排查毕）——原：（fqdt TODO 45 号教训移植）：`-v` 日志镜像与 ui 进度/spinner 并发拼行

OC-16. `[x]` ✅ **config 键说明可见化**（本批实现：config.rs all_keys 扩三元组18键含可选值/含义，config list 三列表格 键/值（默认|已配置）/说明，set/unset 分支实测过，三绿78 passed）——原：（fqdt TODO 73/48 + CONFIG-INI.md 精神）：ncm 是 config.json 无注释——评估 `config list` 带每键可选值/含义/默认（源头 config.rs 模块注释已有键表），help 不列配置键原则不变

OC-17. `[x]` ✅ **占位符联合规范对齐**（fqdt TODO 69④）：位置参数 value_name 用 `<id|link>` 联合占位（如 download `<TARGETS>` → 语义化），与 fqdt `<id|path>` 风格一致——已实现：11 处位置参数加 value_name（fqdt `<id|path>` 风格：download/play→`id|link|kw`、like/info song/lyric→`id|link|kw` 或 `id|link`、playlist remove→`id`、search→`关键词`、info mv→`id`），78 passed + help Usage 实测生效

OC-18. `[x]` ✅ **全命令输出四问巡检**（fqdt TODO 71 用户痛点模式 + TUI.md 四问）：逐命令过输出——行首前缀一致、不超宽、对齐、量词先行、空结果一句话、无 tips 尾行；发现的问题逐条落盘——已巡检 12 命令输出：前缀✓（✓×▸·统一）/对齐✓（表格 pad）/量词先行✓/空结果一句话✓（未搜索到结果·云盘为空·未找到: {target}）/TTY 不超宽✓（表格 fit 76-78 列实测、dry-run 行加 truncate 带…实测、管道全宽=设计）；顺带修 completions panic（playlist rename required/optional 位置序违规，字段调换=**breaking** `rename <新名> [名或ID]`）；观察项：管道下 spinner 落一行进度（可接受）、clap 参数错误 tip 行（内置未动）

OC-19. `[x]` ✅ **切曲反馈 toast 持久到切换完成**（已实现+pty 实测：`▶ 下一曲` 持续显示至 goto 下达即淡出，歌名行帧无残留；78 passed+clippy 0）（m0133 用户原话：「对于上一曲和下一曲的toast的显示，我希望直到这首歌真正被切换了，这个toast它就一直显示在那里。嗯当切换完毕之后，他就可以淡去了。」）：`◀ 回退`/`▶ 下一曲` 反馈从 2s 自动消失改为 hold——持续显示直到 guard 检测 pos 变化（歌真正切过去）才清除；兜底超时 ~10s（切曲失败/队尾不回卷不切歌时防永久挂着）；其余反馈（暂停/音量）维持 2s 照旧

OC-21. `[x]` ✅ **多 subagents 全面底层优化+从上到下 bug 修复**（m0194 用户原话见下，6 批次全完成；report 单轮遍历与 is_loves_playlist 按 id 评估后跳过=低收益/需新 API 调查，记入 PLAN-opt.md 明确不动清单）：4 subagent 调查（浓缩进 ncm-rs/PLAN-opt.md）→批次1 cd4186b（7项bug）、批2 3dc29cb（保鲜TTL 300s）、批3 a5c410b（IPC 3连→1连/指数退避/feed+radio 超时）、批4 4df9d70+71d95dc+7c52bb1+ae405fa+33729ed（下载IO/RTT/limit下沉/buffered/join!/去重）、批5 f862a7f+12b5f15（LineSig免clone/双读锁合一/backfill秒级化/画布锁外构建/term宽缓存）、批6 13e1f45+9718a36+ca10335+2d28722+f20171f（杂项+search join_all+进度150ms节流）全部 push，三绿 78 passed+播放/下载冒烟过

OC-22. `[x]` ✅ **封面写入放宽**（e606c59：下载按 原样→https→500ms后原样 三段重试、标签写入 200ms 重试一次、规格化失败改提示；附带修 config mtime 缓存同秒旧值 flaky——写盘后 invalidate；78 passed×2+封面嵌入实测 audio+video；待用户观察是否还报）（m0367 用户原话：「对封面的写入，我希望它能更宽松一些，因为它总是出现封面写入失败，但实际上它是可以被写入的问题」）：用户常看到封面写入失败但实际可写；文案只有两条候选（均 ui::info 不进 run.log，故远端日志 0 条不代表没发生）：main.rs:969「封面下载失败（不影响文件）: {e}」、main.rs:1004「标签写入失败（不影响文件）: {e}」；放宽措施：①封面下载失败重试 1-2 次（间隔 500ms）②picUrl http:// → https:// 重试 ③save_to_path 失败重试 1 次（「实际可写」=瞬时占用/句柄重试即成）④prepare_cover 静默跳过改提示；改完三绿+commit

OC-27. `[x]` ✅ **播放模式重设计：补顺序播放+默认顺序**（**用户拍板 question**：Tab 循环 = 顺序→列表循环→单曲循环→随机→随机循环→心动，顺序播放为默认；m65 原话「首先应该默认是顺序播放，但是没有顺序播放这个选项」）（4621bf0：Sequential 枚举+默认+Tab 序列 顺序→列表循环→单曲循环→随机→随机循环→心动→顺序，pty 7 次 Tab 序列实测回绕，IPC 查 loop-playlist=inf）

OC-29. `[x]` ✅ **roam 后续续曲全部失败（for roam is 3）**（2026-12-08 v0.4.9 `d30d400` 三层根因修复）：①续取 while 原在 `pos+3<count` 守门之后，pos<3 时 8 首余量完全不续，mpv 只剩 3 首缓冲播完即退（42 首只放 6 首实锤）——while 前移到守门之前（自带 pos+8 门槛）；②取址总预算 6s < fetch_row 单首 lossless→官方→VIP→mirror→第三方串行链路耗时，guard 续取连续超时（实测 [feed] 每 6.002s 灭一条）而启动侧 fetch_urls 无超时所以能成——放宽到 30s；③失败 item 已 pop 即丢，36 首几轮烧光——回插队尾轮转+连续 2 败 break 等下轮。另失败提示带原因（取址超时/无播放地址/版权）+log::warn 落 run.log（ui::skip 原不进日志）。冒烟 42 首开播 playlist-count 6→8、零失败；三绿 80 passed+clippy 0；发版链 run 48000997027 全绿、gzip -t 过、字节对 517bbb8c、远端 `ncm 0.4.9`。遗留观察：refresh_path 保鲜取址仍 6s 超时（超时用旧链继续不丢曲，属 #31 域，若 403 跳转频繁再放宽）

OC-31. `[x]` ✅ **循环模式播完一遍直接退出（不回卷）**（m87 用户原话：「似乎循环播放，无论是哪种循环，好像在某些情况下，等一遍列表播播放完之后，它不会回到开头继续播放，而是会直接退出」）：根因=网易直链 ~10min 过期（main.rs:2667 注释）+保鲜窗口仅当前曲±5首/60s（播到尾时头部早已出窗）+**回卷是 mpv 自动做的不经 ncm** → 回卷瞬间加载头部旧 URL 403 逐项跳过 → 全 broken → mpv idle=no 退出 → ncm 跟退；「某些情况」=队列>~10min；修法=guard 保鲜加「回卷预热」：循环模式(ListLoop/RandomLoop)且 pos 进入尾部窗口时额外刷头部 [0,6) 直链（最后一首时长 3-4min > 60s 周期，来得及）（3a8113e：guard 保鲜加 near_end 头部 [0,6) 预热，ListLoop/RandomLoop pos 进尾部窗口触发；三绿 80 passed；真实过期待用户长列表实测）

OC-30. `[x]` ✅ **播放时切换模式的交互设计复审**（m65 用户原话：「而且你能懂我在播放时切换播放模式我的实际需求吗？你现在落地的实现，它符合人的正常认知和习惯吗？」）：意图解包——用户要的不是「技术属性开关」而是「像音乐 App 一样按一下换个模式、所见即所得」；正常认知=网易云/主流播放器：默认顺序播放、模式按钮循环切换、切换即时生效且当前播放不中断；待 question 澄清模式集合与顺序后与 #27 合并实施（与 #27 合并落地：意图解包=音乐 App 按钮式体验，用户拍板 question 顺序）

OC-26. `[x]` ✅ **-T shuffle 显示与实际播放错位（0.4.6 回归）**（用户原话：「它显示的名称和正在播放的不一样. 并且我试了好几遍，它从第一首开始就已经错位了」「现在正在播放动物世界」「且没有错误提示」；复现 `ncm play 537012213 list.17618659828 -n 25 -T shuffle …` 显示 unravel 实际动物世界）：根因=#25 批A 把 shuffle 映射 mpv `--shuffle=yes`，mpv shuffle 重排自身 playlist 数组（或改变 pos 语义），ncm ts[pos] 索引与 mpv 数组不同序 → 全面错位（显示/续入 pos+3/对账 queue.get(pos) 都基于两边同序假设）；修法：**mpv shuffle 恒 no**（随机一律 ncm 侧洗牌，恢复 shuffle_by_time 入队洗牌 + Tab 切 shuffle 时洗牌 srcs 尾部并重建 mpv 尾部（guard 结构写者原则）+ loop-playlist=inf 承载循环），RandomLoop 同理；先实证 mpv shuffle 是否重排数组 ——【修复完成（2026-12-06）：06da449 实现（props shuffle 恒 no/入队 shuffle_swaps/NavCmd/Tab ShuffleTail 洗尾重建/RandomLoop=ListLoop 属性+ncm 侧洗牌）；三绿 fmt✓ clippy 0 **80 passed**；d5a1d9c bump→tag v0.4.7→CI run 47604319589 RC=0→release 7 资产；aarch64 sha=b99626e1f3d403bad8e82646fd19a31ea5fe38581b30072998033e5304de6914 字节对；47.95 挂期间 pending→2026-12-07 恢复后已补部署：47.95+平板 ncm 0.4.7 双端 sha 字节对 ✓】

OC-25. `[x]` ✅ **Tab 播放模式切换**（批A `7fb78ae`：PlayMode 五模式+mpv 三属性映射+stdin Tab 循环 toast+`-T` 初始（-T>config play.mode>shuffle）+config play.mode 键+删 --shuffle/shuffle_by_time；批B：intelligence 接口+feed 分流+FM 回退；三绿 78 passed+Tab pty 冒烟「模式·单曲循环→随机播放」循环回绕实测；intelligence 真实调用待用户实测，参数错时回退 FM 兜底）

OC-23. `[x]` ✅ **多目标 play 单空结果整体垮掉**（m498 用户原话：「如果我在配时，比如拼接这样的结构ncm play "Unravel (Acosmic)" list.xxx ... 由于第一个搜索的结果它是空的，所以他就会报错，然后他就会整断垮掉，而不会去继续下一段索引的获取。即使下一个结果它是有的」；0769b10 实现：target_errs 收集+ui::fail 提示+continue，全失败由 songs.is_empty() 兜底；冒烟 album.99999999999+list.19723756 → fail 行后 JSON 照常输出）——原：（多目标（关键词+歌单混合）时第一个关键词搜索空 → bail 整个命令，不继续后续目标）

OC-24. `[x]` ✅ **纯数字关键词被当 id 不搜索**（m503 用户原话：「我使用引号把数字纯数字字段给框注，他居然仍然会把他当成id,而不是脱敏成为搜索的字符串」；0769b10 选候选①：纯数字目标 resolve_target 失败/空 → ncm.search 降级（有效 id 仍优先）；冒烟 play 99999999999 → 降级搜索出果 exit0；局限：数字是有效 id 但用户想搜名字时仍走 id——后续可加 --search 强制）——原：（引号在 shell 层已消失程序无法区分，纯数字→id 是现有启发式，候选①②③）

OC-20. `[x]` ✅ **duration 对账告警乱报，换稳定标识方案**（实施定稿：删 duration 弱代理告警 + guard 每 60s URL 真值全量抽检 count 相等也查——「从对账领域借鉴」=用强标识低频抽检替代易变属性高频代理；候选①song id 主键**不可行**（实测 mpv 侧无 id 源：在线 URL 无 song id、下载文件名 `{artist} - {title}` 无 id、media-title=path），候选②放宽阈值治标弃用；实施后 78 passed+播放冒烟）——原：（m0182 用户原话：「你这个题目与实际信息音频不符，他根本就是乱弹嘛。我觉得你还是得考虑一些其他方法，或者从其他领域借鉴。」）：0.4.3 实测 400 首报 358 次 ≈ 每首都报 = 系统性误报非真错位；现法 = mpv duration 事件 vs `ts[cur_idx].duration_ms` ±5s（时长是易变属性当代理信号太弱：漫游元数据偏差/试听截断/广告头都触发）

- v0.4.3 发版（2026-11-25/26）：`693a8d1`(#17 占位符 id|link) + `7432a62`(#18 四问巡检+rename panic 修复) + `991076d`(#19 切曲反馈 hold) + `fb8a654` bump + `161248e`(修 Windows 构建：FEEDBACK_HOLD_TTL 补 cfg(unix)，本地 rustup target add 两次 ENOMEM 改由 CI Windows job 验证) → tag v0.4.3 强移 161248e → CI 全绿（5 平台+release+Deploy）→ release 8 资产、3×.gz gzip -t 全过 → 远端 `ncm 0.4.3` 部署 ✓（.new+rename 不打断运行）。**用户实测 400+ 首漫游**：0.4.3 会话零 WARN、`判定：mpv 无 insert-at` 归零、`verify ok：复读全等`+`✓ 队列已修复` 恢复（对账修复实战生效）、duration 告警 358 次全走 [toast] 不再打屏。遗留观察：duration ±5s 阈值告警量仍大（根因=漫游元数据偏差或残余错位，仅 toast 不乱块）。

- v0.4.2 发版（2026-11-25）：`ae67a64` bump+tag、CI 6 job 全绿、release 7 资产 3×gz gzip -t 过、CI 自动部署远端 `ncm 0.4.2`；内容=duration 告警改 toast（打屏乱歌词块修复）+ insert-at/verify 竞态 sleep（0.41 误判停修复根因）+ C16 config list 三列表格；用户 11:34 已重启新会话实测中。

- v0.4.9 发版（2026-12-08）：`d30d400`（#29 续取窗口前移+取址预算 6s→30s+失败回插队尾不丢曲+失败原因入屏与 run.log）+chore `8f281ea`；run 48000997027 全绿、gzip -t 过、解压字节对 517bbb8c=远端 ~/cmd/ncm、Deploy 输出 `ncm 0.4.9`；冒烟 42 首 count 6→8、[feed] 日志实证三层根因。\n- v0.4.8 发版（2026-12-07）：`4621bf0`（#27/#30 顺序播放默认+Tab 六模式循环，用户拍板顺序）+`3a8113e`（#31 循环回卷头部预热防过期退出）+chore `e2fd067`；run 47752343184 全绿、gzip -t 过、Deploy 输出 `ncm 0.4.8`；IPC 实测 loop-playlist=inf/shuffle=False、Tab 六模式序列冒烟过、80 passed。\n- v0.4.7 发版（2026-12-06）：#26 shuffle 错位根治（`06da449` fix + `d5a1d9c` bump + `f04e14a` append+remove 重建 mpv 尾部，80 passed 含 2 新单测，pty 冒烟项数守恒/首项保留/尾部重排全过）；首发 tag 指 d5a1d9c 不含增补 → 挪 f04e14a 重推，run 47608642065 全绿、7 资产 gzip -t 过、Deploy 输出 `ncm 0.4.7`。\n- v0.4.6 发版（2026-12-05）：`0769b10`（#23 多目标单失败继续+#24 纯数字降级搜索）+`7fb78ae`（#25 批A Tab 模式）+`9a90ab6`（批B 心动数据源）+chore `e8461bb`+fix `8897985`（apply_play_mode cfg(unix)，Windows E0425）+ci `f030fb6`（release 挪 Deploy 前）；run 47541558253 build 全过、release 7 资产 gzip -t 过；Deploy 补跑成功（用户恢复设备后 rerun，输出 `ncm 0.4.6`），全 run 绿。\n- v0.4.5 发版（2026-12-05）：`90e2410`（#20 duration 乱报根治：guard 60s URL 真值抽检替代弱代理+LyricTrack.duration_ms 死字段清理）+ chore `25f8829` bump；run 47529349773 全绿，3×.gz gzip -t 过，Deploy 输出 `ncm 0.4.5`（远端已生效）。

- v0.4.4 发版（2026-12-05）：`161248e`(v0.4.3) 后攒 16 commit 全发——批次1 `cd4186b` 7项bug、批次2 `3dc29cb` 保鲜TTL、批次3 `a5c410b` guard降连退避超时、批次4 `4df9d70`/`71d95dc`/`7c52bb1`/`ae405fa` 下载IO/RTT/limit下沉、批次6 `13e1f45`/`9718a36`/`ca10335`/`2d28722`/`f20171f` 杂项、`33729ed` 歌词封面join、`e606c59` 封面放宽#22、批次5 `f862a7f`/`12b5f15` overlay热路径；chore `c8cc52b` bump；首发 CI 因 LineSig 抢 `#[cfg(unix)]` 令 Windows 编译挂 → 修复 `189aeb9` tag 挪位重推；run 47526174130 全绿，release 7 资产 gzip -t 过，Deploy 输出 `ncm 0.4.4`（远端已生效）。待用户实测 sign。

- v0.4.1 发版（2026-11-24）：`8059638` bump+tag、release 8 资产字节验证 gzip -t 过；CI release job 因远端 ncm 运行中 scp ETXTBSY 失败 → 手动 a5ba19b 前 artifact rename 部署成功（远端 `ncm 0.4.1`），CI deploy 已改 `.new`+rename（`a5ba19b`）。等用户 100-500 首测 sign。

OC-D1. `[x]` **v0.4.0 发版**（eb092bc，run 45190781495）：breaking 删 ncm fm + FM 模式 + version 子命令 + toast IPC + CI Deploy 首跑 ✓；release 四平台资产 gzip -t ✓（aarch64 静态 ELF 8.7MB）；远端 `~/cmd/ncm --version` 由 Deploy 步骤内建验证通过；`gh secret set FQDT_DEPLOY_KEY --repo addallno/ncm-cli` 补设（首跑 SSH_KEY 空失败 → rerun 成功）

OC-D2. `[x]` **FM 漫游升级**（b423c09，PLAN.md 8 步全过）：eapi `/v1/radio/get` 带 mode/subMode/limit、`fm.mode`=FAMILIAR 默认、t 踩键（`play.trash-key`）、删 `ncm fm` 子命令、HELP-DESIGN.md 落地；77 passed

OC-D3. `[x]` **`ncm version` 子命令**（m0145）：`ncm version` → `ncm 0.3.52` ✓

OC-D4. `[x]` **CI 自动部署**（m0146）：ci.yml release job scp aarch64 → `u0_a207@47.95.13.125:48022 ~/cmd/ncm`，复用 `secrets.FQDT_DEPLOY_KEY`（用户确认）

OC-D5. `[x]` README intro 改英文（m0150）

OC-D6. `[x]` 双向保鲜 / 窗口≤5 免 refresh / `>` 对称接管 / lrc offset（f6c3db8）（RangeSpec+parse_range sed 语义 N/-N/A-B/A,/A-、0=全部兼容；消费=resolve 单源 O(start+count)/多源全量防错位、搜索 n=fetch、统一 apply 在心动/shuffle 前；单测 range_tests、冒烟 3→3首/2,4→3首/4-→97首/0→100首/双target总截2首、help 五路过）（矩阵核对全消费点：near_end 回卷预热仅 ListLoop=mpv 回卷配套、pos+8 续取、保鲜窗口5/6——三余量看似重复实为三机制；name/key/props 三投影、effective_shuffle 门控 vs shuffle 恒 no 两层、启动洗牌/ShuffleTail/S 键三路径各有时场。**发现真 bug**：心动不清 pending——800+ 首原列表播完推荐才触发（形同顺序），修=启动清 pending，冒烟 count=1→0.4s 后 intelligence 推荐 148 首）（发现四项：①-T doc 违反 help checklist 多段+全角括号→0.4.15 已修；②-n 旧 limit 多 target 双重截断错位→0.4.16 修（multi_source 全量）；③心动 pending 不清→0.4.16 修；④guard 续取成功无日志排查难→心动补成功日志。遗留=远端部署待设备上线补跑 49797425431）。**v0.4.16 CI run 49805427626 收据**：check+五路 build 全绿、release 资产 gzip-ok 字节 `0e86f0c477ebb05bef50229189700fad`（`/tmp/rel416` 实测）；仅 Deploy 失败=远端设备离线（实时探测 Connection refused 同），待上线 `gh run rerun 49805427626 --failed -R addallno/ncm-cli`
