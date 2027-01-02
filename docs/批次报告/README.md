# 批次报告索引

每完成一个开发批次，这里加一行，并在本目录写一份该批报告。报告是给人读的：先说结论和对你（owner）的影响，再列改动与验证证据，最后写下一批做什么。审查随时可做，不必等批次结束。

| 批次 | 日期 | 一句话结论 | 报告 |
| --- | --- | --- | --- |
| 批 0 | 2027-01-01 | 文档治理波次落库，第六轮问答卡与批 0–批 8 计划定案，两项架构口径写成 ADR，每批提交前新增 OCR 审查门禁 | [批 0：文档治理与批次计划](./批0-文档治理与批次计划.md) |
| 批 1 | 2027-01-01 | 可靠性高 1–4 与中 5/6/7 全部落地（含握手版本校验与 Fatal 分流），能力位改口径为「当前可用」，设置窗标题栏/默认菜单/裸英文键名/状态点语义四项视觉 P0 收口；门禁全绿 | [批 1：可靠性收口与 UI 视觉 P0](./批1-可靠性收口与UI视觉P0.md) |
| 批 2（预备） | 2027-01-01 | 真机验收操作卡写好，并新增 OS 级命中测试探针 `winprobe`（把 Z 序抬层、工具条点击死区、总开关回穿透从「测不了」变成可判）；`stage_e2e` 在本机必失败已定罪为无交互桌面，非批 1 回归 | [批 2：真机验收操作卡](./批2-真机验收操作卡.md) |
| 批 3 | 2027-01-01 | 键盘统一落码：`WH_KEYBOARD_LL` 进 sidecar 且与鼠标钩子同线程同消息循环，`input.textFocus.set` 从「只计数」变成真消费（聚焦时整层放行，含侧键），装钩门改为「总开关开且未聚焦」且 `GS_INPUT_HOOK` 默认 0；`globalShortcut` 保留为回退不注销；新增跨语言动作表漂移门禁 | [批 3：键盘统一](./批3-键盘统一.md) |
| 批 4 | 2027-01-01 | 设置页五个缩放项改完即时生效（快照接进缩放热路径，未改协议）；测试分文件后 `native/` 无新增超 500 行文件；提交前 OCR 9 条全部复现并修掉（含两条 A3 红线的触发键遗留与一处 `version: 0` 哨兵冲突）。批 2 是 owner 真机项待回，批 3（键盘统一）未开工 | [批 4：配置热更新](./批4-配置热更新.md) |
| 批 5A | 2027-01-01 | 放大镜（A2）从桩变成真能用的系统放大镜：`magnifier.set` 被消费并回 `Health`，设置页四个放大镜项热生效，能力位改回 DLL 探测结果；圆角按 owner 口径落地为 `SetWindowRgn` 区域裁剪（默认 16 逻辑像素、硬夹短边一半），`magnifier.shape` 因协议无该字段本批不生效。门禁全绿（gs-sidecar lib 68、gs-win 88、vitest 12 files / 94 passed） | [批 5A：局部放大镜最小环](./批5A-放大镜最小环.md) |
| 批 5B | 2027-01-01 | 光标高亮环与点击波纹从协议占位变成真能画：自建 layered 层 + `UpdateLayeredWindow` 脏矩形（8 位 alpha 软边，实测只碰约 6.9% 画布像素），`fx.set` 与 `fx.style.params` 均被真消费并回 `Health`/`Degrade`，设置页参数热生效；出厂值按 owner 口径改从 PRD（内径 40 逻辑像素、环宽 2、波瓣振幅 0.02 ≈ ±0.8px，PRD:159 的 ±2px 是时间呼吸），删掉 `constants.ts` 里零引用的 `RING_DEFAULTS`。**聚光（spotlight）本批不实装**（只在请求边界点名降级），JS 脚本沙箱与设置页代码框留批 5C，故 A4 只算部分通过；未新增能力位。OCR 审查 17 条逐条核实，13 条落地并补回归测（含 BGRA 通道序写反这一真 bug）。门禁全绿（gs-win lib 111、gs-sidecar lib 87、vitest 12 files / 102 passed、typecheck 与协议检查 0 问题、三页 build 0） | [批 5B：光标特效（高亮环 + 点击波纹）](./批5B-光标特效.md) |
| 批 5C C1 | 2027-01-01 | 形状做成独立协议通道 `shape.set{target, shape}`（码 `0x12`，几何在 `gs-win/src/shapegeom.rs`），放大镜先接上 7 种形状并支持 `shape:null` 清除；顺手修掉批 5A 一条真 bug——建窗后没把句柄存回，透镜只存在一拍，跟随与贴形状都走不到。`magnifier.shape` 设置项仍未接 UI，聚光 `target=spotlight` 本批明确回 degrade 等 C2。OCR 复审 11 条逐条核实，10 条落地补回归测（含圆角多边形弧段整体偏 90° 致区域凹陷）、1 条留档。门禁全绿（gs-win lib 130、gs-sidecar lib 90、gs-protocol 16、vitest 12 files / 109 passed、typecheck 与协议检查 0 问题、build 0）。`lensctl.rs` 涨到 519 行越线，记 C2 前置 | [批 5C C1：统一形状通道](./批5C-C1-统一形状通道.md) |
| 批 5C C2 | 2027-01-01 | 聚光从「只记开关位」变成真绘制：整屏压暗层 + 形状挖洞（8 位 alpha 软边，预乘 BGRA 只改 alpha），分层窗机械从 `fxlayer.rs` 抽成 `layerwin.rs` + `layerclass.rs` 供环层与遮罩层共用。层序口径已用真机探针改判：`SetWindowPos(HWND_BOTTOM)` 会清掉本层 `WS_EX_TOPMOST`（**不可用**），改为同线程 `place_below(环句柄)` 插到高亮环之下 + 主进程重排置顶带。成本靠两条硬规则——提交指纹未变一帧不传（静止零上传）+ 活动期限频 ≤30fps；门槛已定死特效线程 CPU ≤8%（4K@30fps），超线先降规格只画洞外接框。`shape.set{target:"spotlight"}` 与 `fx.style.params.spotlight` 都真生效（未改协议）。C1 两项前置收口：`OwnedRgn` 接管区域所有权、`lensctl.rs` 519 → 397 行。两轮 OCR 共 29 条逐条落地并补回归测。门禁全绿（gs-win lib 152、gs-sidecar lib 102、vitest 113、`check:protocol` 零漂移）。4K 整幅成本、压暗范围与软边观感待 owner 真机；本批无 UI 入口（随 C3） | [批 5C C2：聚光遮罩](./批5C-C2-聚光遮罩.md) |
| 批 5C C2.5 | 2027-01-02 | 聚光层位次改事件驱动：新增下行 `fx.spot.shown`（`0x8A`，带 `gen` 代际），特效线程按 `is_live()` 的亮/灭边沿上报，主进程据此重排置顶带，120ms 猜延时降级为兜底；同时 `server.rs` 1106 → 500 行，按消息族拆成 `server_conn/_zoom/_lens/_fx/_server_degrade` 五片并逐臂核对控制流（行为逐字一致，未改任何测试）。门禁全绿（gs-win 152、gs-sidecar lib 104、gs-protocol 16、vitest 13 files / 113 passed、typecheck/build/check:protocol 0 问题）。真机 A4 层序观感仍待验；`server.rs` 恰好贴线，C3 开工前需再让一批 | [批 5C C2.5：层序回报与 server 拆臂](./批5C-C2.5-层序回报与server拆臂.md) |
| 批 5C C3 | 2027-01-02 | 用户特效脚本沙箱真能跑了：特效线程内嵌 QuickJS（单次求值 8ms、装载 50ms、脚本内存 8 MiB、栈 1 MiB，连 3 拍超时即停用并回原因），脚本每拍可改高亮环的内径/环厚/振幅/波瓣/颜色/alpha，只覆盖明确给出的字段。新协议 `script.set`（`0x13`）与 `script.status`（`0x8B`），`Capabilities.scriptSandbox` 取 `Option<bool>`（老 sidecar 缺键必须在类型层就读得出「缺失」），控制面据此闸门并在设置页隐藏脚本区。设置页代码框 `onBlur` 提交，超限整份拒绝（issue 用 `invalid` 不用 `clamped`），日志只落字节数不落正文。探针 release 档实测整拍 66.6µs（8ms 预算余量约 120×）。门禁全绿（gs-protocol 19、gs-sidecar 128、gs-win 152、vitest 157 passed 含活体、typecheck/build/三页/check:protocol 0 问题）。`frequency` 与 `points` 本批只解析不接线（随 C3-d），A4 的脚本项已实装待真机目视 | [批 5C C3：脚本沙箱](./批5C-C3-脚本沙箱.md) |

约定：

- 批次范围与顺序见 `docs/04-进度记录.md` 文末「2027-01-01 第六轮问答卡（批次计划）」。
- 每晚成一批发一次：门禁全绿 → OCR 审查并逐条核实 → 写本目录报告 → 提交 → 普通快推 `origin/m1/skeleton`。
- 报告命名 `批N-<主题>.md`；需要 owner 动手的验收项在报告的「需要你做的」一节列出，未验证项如实写明，不写成已通过。
