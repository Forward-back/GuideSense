# 批 1 · 可靠性收口与 UI 视觉 P0

对应看板：B0-1、B0-2（UI P0 部分）。
依据：`docs/04-进度记录.md` 三轮审查缺陷表（2026-12-31）+ 本批开工时的只读复核（部分草稿结论在复核中被推翻，见 §5）。
目的：把控制面对外暴露的状态（状态快照、能力位、降级、窗口门控）钉到与实际实现一致，让批 2 的真机验收有可信基线。

## 1. 修掉的缺陷

| 编号 | 复核后的真实机制 | 落地位置 |
| --- | --- | --- |
| 高1 | `outbox` 直写帧时不看连接阶段，握手期写帧会被服务端判 `message before hello` → `NotHandshaked` fatal，连接被打进 rejected 且不再自动重连 | `src/main/src/sidecar/outbox.ts:34-36` 门闩改判 `client.currentState === "online"`；`supervisor.ts:241` `zoomEnabledSet` 与其他出站一样走 outbox（未连接时挂起，重连后 `resend()` 补发） |
| 高2 | 能力位与实装不符：`magnifier` 位取自 `Magnification.dll` 导出探测，但 `magnifier.set` 是桩；`mirror_zoom` 无条件 true | `native/crates/gs-sidecar/src/server.rs:560-600`（`hello_ack_for`）：口径写进注释——位表示「该能力现在可用」，不是「DLL 存在」。`magnifier` 恒 false + 新增 Magnifier 降级条目；`mirror_zoom = capture 探测结果` |
| 高3 | 运行期 `degrade` 帧只 emit 事件，从不进快照，工具条永远看不到后续降级 | 新增 `src/main/src/sidecar/degrade.ts`（`degradeFromMessage` / `upsertDegrade` / `mergeDegraded` 按 feature 去重）；`supervisor.ts` 持 `liveDegrades` 台账，`getStatus()` 合并 `hello_ack.degraded` + 运行期台账，换连接清空（`:206`）；`index.ts:101` 收到 degrade 即 `emitState()` |
| 高4 | 托盘「显示工具条」直调 `windows.setToolbarVisible(true)`，绕过总开关并把 `toolbarUserVisible` 污染成 true | 新增 `src/main/src/toolbar-policy.ts`：`resolveToolbarVisibility(enabled, userWants) = enabled && userWants`；`index.ts` 托盘路径只登记意图再裁决，`state.ts:189-192` IPC 路径改用同一函数 |
| 中5 | 驱动线程一次写失败即永久退出且无日志（详见 §2） | `native/crates/gs-sidecar/src/driver.rs` |
| 中6 | `shutdown()` 先摘 IPC → 等 `sidecar.stop()` 1.5s → 再销毁窗口，期间工具条每秒的 `state.get` 报 `No handler registered` | `src/main/src/index.ts:125-136`：改毁窗口 → 摘 IPC → 停 sidecar |
| 中7 | `ZoomMachine::tick` 只更新 `cam.x`，`cam.y` 自 `new()` 起恒 0 ⇒ `view.frame.ty` 写死 0 | `native/crates/gs-win/src/state.rs:183-207` 补 y 轴 + `cursor_vy()` 桩 |
| 握手 | `server.rs` 从不校验 `Hello.protocolVersion`（`docs/02-架构设计.md` §9 要求） | `server.rs:372-386`：主版本不符 → `Fatal{VersionMismatch}`（此前该错误码全仓从未发出）、不写 `session.hello`、关连接但服务继续接受新连接 |
| Fatal 分流 | 任何 fatal 一律 `setStatus("rejected")`，而 rejected 不自动重连（`supervisor.ts:189`）⇒ 可自愈故障也要人工点托盘 | `supervisor.ts` 新增 `isTerminalFatal()`：仅 `TOKEN_REJECTED` / `VERSION_MISMATCH` / `BAD_MAGIC` 停在 rejected，其余走 `handleFailure()` 重连补发；`this.client = null` 先摘客户端，避免 `destroy()` 触发的 close 二次退避 |
| UI P0 | 状态点三档（在线/降级/离线）文字色被 `apple.css` 写死成中性灰，且 `starting/restarting/stopped` 全折叠成「离线」，而 offline 文案写着「正在重启」 | `toolbar/src/i18n.ts` 新增 `sidecarStatusLabel()`（按状态映射 `status.sidecar.*`，未知回落 offline）；`shared/src/i18n.ts` 补 `starting`/`restarting` 键并把 offline 文案改成「可在托盘重试」（supervisor 的 offline = 退避预算耗尽，不再自动重连）；`apple.css` 放开 `.gs-bar .status.gs-badge-*` 的文字色 |
| UI P0 | 降级条把裸协议枚举名（`tracking` 等）直接给用户看，且只显第一条无提示；能力位未知时工具条按「可用」处理（`magnifier ?? true`），离线也能点 | `toolbar/src/i18n.ts` 新增 `degradeLabel()`（feature → `status.degraded.*`，未识别回落原文）；多条降级显「首条 + `+N`」，完整清单进 `title`；`toolbar/src/App.tsx:52-55` `magnifier ?? false` 与 `mirrorZoom` 对称；`shared/src/i18n.ts` 补 `capture`/`tracking`/`overlay` 三条降级文案并改掉 `magnifier` 那句与实际相反的措辞 |
| UI P0 | 设置窗在 Win11 上是原生浅色标题栏（深色页配一条白），且未 `setApplicationMenu` ⇒ 附带一套英文 File/Edit/View 菜单 | `window-factory.ts:119-130` `titleBarStyle: "hidden"` + 深色 `titleBarOverlay`（height 40）；`index.ts` `Menu.setApplicationMenu(null)` + 非打包构建用 `before-input-event` 补回 Ctrl+Shift+I；`settings/src/styles.css` `.page` 顶部 padding 归零 + 自绘 `.titlebar`（drag，`width: calc(100% - 140px)` 让开系统按钮） |
| UI P0 | 设置页枚举值/嵌套子字段/issue 原因值是散落的字符串字面量，i18n 覆盖测抓不到缺译 | `src/shared/src/settings.ts` 新增 `SETTING_ENUMS`、`SETTING_ISSUE_REASONS`；`form-schema.ts` 引用同一真相源；`settings/src/App.tsx` 用 `labelOr()` 渲染枚举 `<option>`、子字段标签、issue 文案；`tests/unit/i18n.test.ts` 加三条遍历覆盖 |

## 2. 驱动写出路径（中5 的完整处理）

复核结论（`native/crates/gs-win/src/pipe.rs:637-666`）：`PumpWriter::write()` 在队列 `PUMP_MAX_QUEUE = 2048`（`pipe.rs:472`）满时返回 `WouldBlock`，而 `driver.rs` 把 `FrameError` 一律压成 `io::Error::other`，调用方只能「任何失败都 break」。后果：客户端停读约 17 秒（2048 条 ÷ 每帧 2 条 ÷ 60Hz）就让视图线程永久退出，而控制面看不见——看门狗只判入站静默，心跳由独立线程照发，`build_health` 回的是冻结 `view_state`，进程活着但不再发帧。

四件事：

1. 反压与断开可区分：`frame_io_error()` 原样透传 `FrameError::Io` 的 kind；线程仅在非 `WouldBlock` 时退出（`driver.rs:92-99`、`:293-300`）。
2. 一帧一个队列目：新增 `gs_protocol::codec::encode_binary_frame`（`codec.rs:118-138`），`write_view_frame` 与 source_lost 的 Degrade 写出改为整帧编进一个缓冲后一次 `write_bytes`。原 `write_frame` 分 header/payload 两笔，第二笔被拒即留下孤儿帧头，帧流永久错位。
3. 跳帧有界且可见：连续 `WouldBlock` 计数，首帧与每 60 次打一行日志；达 `PUMP_DROP_BUDGET = 250`（tick 16ms ⇒ ≈4s）发 `Fatal{INTERNAL}` 并退出线程（配合 §1 的 Fatal 分流才真正生效）。
4. 回归测：`driver::tests::write_view_frame_preserves_wouldblock_and_is_atomic` 断言 `kind() == WouldBlock`，并断言成功路径 `read_frame` 解到帧尾无残字节。

两条恢复路径（写在这里免得下批误以为只有 Fatal）：Fatal 是快路径，但队列满时它自己也可能发不出去——此时兜底是心跳线程同样因写失败退出（`server.rs:310-312`），入站静默触发控制面看门狗 `health-silence`（`src/main/src/sidecar/client.ts:169-171`）→ `close` → `handleFailure()` 重连。驱动线程随连接建立（`server.rs:252-262`），重连即重建，不依赖舞台线程重启。泵通道缺一条「写出链路死亡即终止连接」的显式通道，这条留批 3 泵改造，本批不越界发明。

`send_zoom_state`（`driver.rs:137`）与 source_lost 的 Degrade 写出同样改成整帧单队列目（`encode_json_frame` + `write_bytes`）——提交前审查（§7）指出「两笔写」不止视图帧那条热路径，同一线程里这两处一样能留下孤儿帧头，于是本批一并收口，不留到批 3。Fatal 写出加了有界重试：Fatal 自己发不出去就等于把快路径退回 §2 末那条慢兜底，所以连续 `WouldBlock` 时最多再试 20 次 × 10ms，仍失败打一行日志说明依赖对端健康静默重连。

## 3. 决策记录

- 能力位口径改为「当前可用」，代价是 `hello_ack.degraded` 从 1/2 条变 2/3 条（Magnifier 常驻）。宁可多一条常驻降级条目，也不要一个说谎的能力位。替代方案（能力位三态）要动协议生成物，未采纳，留待 owner 定。契约断言同步：`native/crates/gs-sidecar/tests/pipe_ipc.rs:135-166`、`tests/stage_e2e.rs:159-169`、`server.rs:726-746`。
- Fatal 分流：终态白名单只有三类（token/版本/魔数），未知 code 保守按可自愈处理——重连成本远低于卡死（`src/main/test/fatal-policy.test.ts` 钉住）。
- 工具条可见性裁决抽成独立模块而非塞进 `state.ts`：`state.ts`/`index.ts` 都 import electron，纯函数留在里面就进不了 `src/main/test` 的快测面。

## 4. 门禁结果（真实）

| 门禁 | 结果 |
| --- | --- |
| `corepack pnpm typecheck` | 通过（exit 0） |
| `corepack pnpm check:protocol` | 通过（42 个类型模块，无漂移） |
| `corepack pnpm test` | 9 files / 66 passed / 3 skipped（活体集成未开） |
| `cargo test --manifest-path native/Cargo.toml --workspace` | 全绿：gs-win 80、gs-sidecar lib 32、pipe_ipc 3、stage_e2e 4、gs-protocol 15 等，0 failed |
| `corepack pnpm build` | 通过（`tsc -b` + preload 3.2kb） |
| 三页 renderer `vite build` | overlay / toolbar / settings 全部通过 |

新增测试：`src/main/test/{outbox,degrade,toolbar-policy,fatal-policy}.test.ts`（16 例）、`tests/unit/i18n.test.ts` 扩到 11 例（含 `degradeLabel`/`sidecarStatusLabel` 的覆盖与回落）、`src/main/test/settings.test.ts` 加「遍历 `SETTING_ENUMS` 全部枚举键」一例；Rust 侧 `write_view_frame_preserves_wouldblock_and_is_atomic`、`cam_tracks_cursor_on_both_axes`、`hello_protocol_version_mismatch_is_rejected`，并把 `hello_ack` 两条既有单测的降级计数/能力位断言改到新口径。

改动面：Rust 6 文件（含 `tests/pipe_ipc.rs` 契约测）、控制面 TS 9（含 `degrade.ts` / `toolbar-policy.ts` 两个新增）、测试 6（`src/main/test` 5 个 + `tests/unit/i18n.test.ts`）、共享层 3、渲染层 7。

## 5. 未完项与推翻的草稿结论

- **推翻**：草稿里的「工具条缩放档位 ±0.02 色阶容差」无对象可修——工具条徽标色调实际取自连接状态（`toolbar/src/App.tsx:55` `badgeTone` ← `dotClass`，样式 `apple.css:261`），不存在按缩放档位着色的实现。
- **推翻**：草稿写的面板令牌 `--gs-panel: rgba(28,28,32,0.72)` 不存在。现值是 `apple.css:22` `--gs-material-bg: rgba(28,28,30,0.72)`、`apple.css:23` `--gs-material-panel: rgba(28,28,30,0.55)`（注释已标「预留」）。设置页是否改走材质令牌属视觉取向，留批 2 真机看屏后定。
- **未做**：`degrade.ts` 的「控制面本地条目」（sidecar 重启中等）目前只在合并层留了接口，尚未有生产者写入。
- **未做**：能力位三态化（需改协议生成物）。
- 能力位/HelLo 校验/Fatal 分流的**行为**只由单测覆盖，端到端（真进程 + 真管道）路径要在批 2 随 P0 真机验收一起看：`pipe_ipc.rs` 走的是真管道，但没有覆盖「版本不符客户端」与「驱动反压 Fatal → 自动重连」两条。

## 6. 需要 owner 留意的可见变化

- 托盘「显示工具条」在总开关关闭时不再弹出工具条；重开总开关会恢复（此前是重开后工具条不回来）。
- 设置页与工具条的降级条会比以前多一条（Magnifier 常驻未实装），主文案 + `+N` 的排版需真机确认可读。
- 设置窗标题栏变深色自绘（40px 拖拽区），原生英文菜单整体消失；dev 构建 Ctrl+Shift+I 仍可用。
- 旧协议客户端连上来会在 main 日志看到 `Fatal{VersionMismatch}` 行，属预期。

## 7. 提交前审查（OCR）

命令：`ocr review --audience agent -b "批 1 可靠性收口…" --output results/review/ocr-批1.txt`（22 文件 / 21 条发现：1 高 15 中 5 低，用时 3m16s）。逐条人工核实，原始输出留在 `results/review/ocr-批1.txt`。

**高危 1 条 + 中危 15 条全部复现，全部落地**（低危 5 条里 4 条落地、1 条按判断保留）：

| 发现 | 核实结论 | 落地 |
| --- | --- | --- |
| 高：`resolveToolbarVisibility()` 的**裁决结果**被当意图写回 `toolbarAllowed`（`windows.ts:175-180`），启动路径与 IPC 路径同样中招 | 已复现。后果比托盘更严重：总开关关闭期间用户点「显示」，意图被吞，之后打开关工具条永久不出现 | `WindowsManager` 字段改 `toolbarUserWants`，`setToolbarVisible(visible, userWants)` 两参分离，`index.ts` 两处 + `state.ts` 一处调用点跟改 |
| `SETTING_ENUMS` 声称是枚举真相源，`sanitizeSettings` 只硬校验 `magnifier.shape`/`system.language` | 已复现：`capture.sessionMode` / `zoom.holdButton` 任意字符串能一路进快照，设置页 `<select>` 得到无 `<option>` 的值 → 空下拉且不报错 | sanitize 改为查 `SETTING_ENUMS` 裁决；`settings.test.ts` 遍历断言每个枚举键（非法回默认 + 记 invalid，合法值无 issue） |
| 降级映射表是 `Record<string, MessageKey>`，协议漂移静默 | 已复现 | 改 `Record<CapabilityId, MessageKey>` / `Record<SidecarStatusWire, MessageKey>`；`mirrorZoom` 从错用的 `status.degraded.planB`（「已切换单窗口」是批 6 的事）改到新键 `status.degraded.mirrorZoom` |
| `FieldIssue` 手写复制 `SettingIssue` 并把 `reason` 抹平成 `string` | 已复现，`settings/src/guide.d.ts` 的 `GdIssue` 同病 | 两处都改成 `= SettingIssue` 别名（顺带修掉 `GdIssue[]` 不能赋给 `SetStateAction<SettingIssue[]>` 的 tsc 报错） |
| `SETTING_ISSUE_REASONS` 里的 `"unknown"` 不可达（未知键走 `continue` 静默丢弃） | 已复现 | 从 `SettingIssue.reason` 联合与常量里删掉，同步删两条 `settings.issue.unknown` 文案 |
| `degradeLabel` / `sidecarStatusLabel` 无测试 | 已复现 | `tests/unit/i18n.test.ts` 加两例：每个能力位/状态都有译好文案（两语言、六态互不相同），未知值回落原文 / offline |
| 两个纯函数放渲染层进不了快测面 | 采纳，且是结构性问题：`tests/unit` 与 renderer 属不同 tsconfig 项目，跨项目 import 会被 composite 拦 | 两函数与映射表移入 `src/shared/src/i18n.ts`，toolbar 只再导出（`App.tsx` 导入点不变） |
| outbox 门闩一视同仁，但 `resend()` 只补发 `config.update` / `toolbar.visibility` | 已复现：`input.textFocus.set` 丢了不会补，重连后穿透态与实际相反 | 新增 `lastTextFocus` 快照 + `resend()` 补发；注释改成「凡丢弃后仍须长期生效的消息都要留快照」 |
| supervisor `control` / `fatal` 回调缺 `client !== this.client` 校验 | 已复现（同一条缺陷在 ack/close 都有守卫，唯独 control 漏） | `on("control")` 开头加守卫 |
| `TERMINAL_FATAL_CODES` 用裸字符串维护 | 已复现 | 改 `readonly ErrorCode[]`（生成物类型），判定用 `.includes()` |
| 驱动 Fatal 前提自相矛盾：队列满时 Fatal 自己发不出去，且 `send_zoom_state` / Degrade 仍是两笔写 | 已复现 | 见 §2：三处写出全部整帧单队列目 + Fatal 有界重试 + 失败日志 |
| `BadVersion` 分支落进 `Err(e)` 兜底报成 `InvalidJson` | 已复现 | `server.rs` message_loop 单列 `FrameError::BadVersion` → `Fatal{VersionMismatch}` + 日志。（OCR 另指出该分支真实触发面窄：帧头版本与 `Hello.protocolVersion` 同源，老客户端通常在命名管道名 `GUIDENSE.PIPE.v1` 阶段就连不上——事实，保留分支只为不把版本问题报成 JSON 错误） |
| `encode_binary_frame` 未进 crate 根再导出 | 已复现 | `gs-protocol/src/lib.rs:20` 补出 |
| 设置窗拖拽带只在 loaded 分支渲染；`.page` 是 `max-width: 720px; margin: 0 auto` 居中盒 | 都已复现：加载期整窗拖不动；居中盒上做全宽 drag 会顶出横向滚动条且边缘拖不动 | 标题栏抽成 `titlebar(loc)`，加载分支一并渲染；`.titlebar` 改 `position: sticky` 全出血（`width: 100vw; margin-left: calc(50% - 50vw)`）+ `html,body { overflow-x: clip }` |
| `.more` 计数器无任何 CSS 规则；降级态宽度预算原先按「4 个汉字」估低估约 48px | 已复现 | `toolbar/src/styles.css` 加 `.reasons .more { flex: none; white-space: nowrap; }`，预算注释按新文案重算（降级态内容盒需 ≥773，860 窗富余约 23px） |
| 全角标点 `：`/`；` 被输出到 en 文案 | 已复现 | 工具条与设置页 issue 行的分隔符改按 locale 取（`colon`/`sep`） |
| 低：`.more` 缺 `aria-label`；降级明细 tooltip 含英文 `detail` | 前者落地（`title` + `aria-label`，并去掉裸 reason 码）。后者**保留**：`detail` 是 owner 排障要用的原始信息，包成中文反而丢诊断价值 |
| 低：`lib.rs` 再导出、`translate` 缺键抛异常与渲染层兜底重复提示 | 前者落地；后者不改——shared 抛、renderer 兜是刻意分层（`tr()` 注释已写明） |
