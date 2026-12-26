# GuideSense S-9 IME / Focus Spike (Electron)

最小 Electron 原型：透明无边框置顶窗口，默认点击穿透；鼠标悬停到按钮上时临时捕获鼠标，点击“输入标注”进入文字输入态（关闭穿透、窗口可聚焦并聚焦输入框），支持中文 IME 组合输入（Chromium 原生 `compositionstart/update/end`），Enter 确认 / Esc 取消，退出后恢复点击穿透。

## 安装（npmmirror，已验证 26s）

```sh
cd spikes/stage0/ime-spike
export ELECTRON_MIRROR=https://npmmirror.com/mirrors/electron/
export ELECTRON_CUSTOM_DIR="{{ version }}"
export npm_config_registry=https://registry.npmmirror.com
npm install --save-dev --no-audit --no-fund electron@33.2.0
```

- 实测：70 个包，约 26s；`node_modules/electron/dist/electron.exe` 约 189 MB。
- `node_modules/` 已 gitignore；`package.json` / `package-lock.json` 已提交。
- 本地二进制在 `node_modules/.bin/electron`（Git Bash 下可用 `./node_modules/.bin/electron .`）。

## 自动化自测（可测部分）

```sh
cd spikes/stage0/ime-spike
timeout 60 ./node_modules/.bin/electron . --self-test
```

脚本自动完成并打印 `IME_SELFTEST_CHECK <name>=PASS|FAIL`，最后输出 `IME_SELFTEST_RESULT=PASS|FAIL` 并退出（约 4s）：

- 初始状态：`passThrough=true`、`alwaysOnTop=true`、`focusable=false`、`focused=false`，DOM 未进入输入态；
- `window.__gs.enterInputMode()`（与点击按钮同一路径）：`passThrough=false`、`interactive=true`、`focusable=true`、`focused=true`，DOM `activeElement=ime-input`；
- 合成 IME 事件 `compositionstart/update/end`（data="你好"）+ Enter：提交标注 `["你好"]`，退出输入态并恢复 `passThrough=true/focusable=false`；
- 再次进入 + Esc：草稿丢弃、不新增标注、恢复穿透；
- 悬停交互区：`mousemove` 到按钮上 → `passThrough=false`，移到空白 → `passThrough=true`；
- 点击 `#btn` 进入输入态。

**已知限制（如实记录）**：退出输入态后 `setFocusable(false)` + `win.blur()`，`win.isFocused()` 仍为 `true`（输出 `IME_SELFTEST_NOTE exit_focus_released=false`）。即“退出后底层窗口重新获得焦点”未被自动化确认，需要人工验证；正式实现可能需要隐藏/再显示窗口或 Win32 `SetForegroundWindow` 等原生手段。

## 手动验证步骤（真实中文 IME / 鼠标穿透 / 底层焦点）

1. 先打开一个可输入的底层应用（如记事本），把光标放到编辑区并确认其获得焦点。
2. 在 `spikes/stage0/ime-spike/` 下运行：
   ```sh
   ./node_modules/.bin/electron .
   ```
   左上角出现半透明面板 + “输入标注”按钮（窗口无边框、置顶）。
3. **穿透**：鼠标在空白区域移动/点击，应直接作用到底层应用（记事本照常可打字/选字）；控制台输出 `IME_RENDERER HOVER interactive=false pass_through=true`。
4. **悬停捕获**：鼠标移到“输入标注”按钮上，鼠标变为可点击（`HOVER interactive=true pass_through=false`），点击按钮 → 面板下方出现输入框并自动聚焦（`IME_STATE {"tag":"enter-input","passThrough":false,"focusable":true,"focused":true...}`）。
5. **中文 IME**：切换到微软拼音等中文输入法，输入拼音并选候选词；`#hint` 中 `IME composing` 应显示 `true`，`draft` 实时显示候选/组合文本；控制台输出 `COMPOSITION_START` → `COMPOSITION_END data="..."`。
6. **确认**：组合态下按 Enter 应确认候选词而不提交；非组合态按 Enter → 底部出现标注气泡（`COMMIT text="..."`），输入框关闭，窗口恢复穿透（`IME_STATE {"tag":"exit-input","passThrough":true,...}`）。
7. **取消**：再次点击按钮进入输入态，输入任意文字后按 Esc → 草稿丢弃，不新增标注，恢复穿透。
8. **底层焦点恢复**：退出输入态后不点击鼠标，直接在底层记事本中打字，确认输入进入记事本（若仍被覆盖层接收，说明焦点未释放——已知限制，记录实际现象）。

## 文件

| 文件 | 作用 |
| --- | --- |
| `main.js` | BrowserWindow（透明/无边框/置顶/初始穿透）、IPC、`--self-test` 脚本 |
| `preload.js` | `contextBridge` 暴露 `window.gs`（enterInput/exitInput/setPassThrough/getMainState/log） |
| `renderer.js` | 悬停捕获、输入态 DOM、IME composition 事件、Enter/Esc、标注提交、自测钩子 `window.__gs` |
| `index.html` | 透明背景面板 + 按钮 + 输入框 + 标注区 |
| `package.json` / `package-lock.json` | electron ^33.2.0 依赖与脚本（`npm start` / `npm run selftest`） |
