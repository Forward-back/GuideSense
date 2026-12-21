# src/preload/ —— 预加载脚本与类型化桥接

## 目录职责

为每个渲染进程（overlay、toolbar、settings）提供最小化、类型化的安全桥接：

- 使用 `contextBridge.exposeInMainWorld` 暴露只读 API 命名空间。
- 将渲染进程的请求转发到主进程，将主进程推送的事件（配置、状态、逐帧视图变换、锚点更新等）以订阅方式交给渲染进程。
- 通道名称与负载类型统一从 `src/shared/` 引用。

## 边界

- 不包含任何业务逻辑，不做数据加工或状态判断。
- 不放行原始 `ipcRenderer`，不暴露任意通道调用。
- 不访问文件系统、子进程、网络或原生模块。
- 保持 `contextIsolation: true`、`nodeIntegration: false`，并尽量启用 `sandbox`。

## 当前状态

**占位，未实现。** 目录中仅有本说明文档，没有入口文件或依赖。

## 后续实现要点

- 按窗口拆分入口（例如 `overlay.ts`、`toolbar.ts`、`settings.ts`）或按命名空间暴露，避免互相可见的 API 面过宽。
- 事件订阅函数返回取消订阅句柄，窗口重载/卸载时清理监听。
- 高频事件（`view.frame`、`anchor.update`）以批量回调形式传递，减少 IPC 开销。
- 与 `src/shared/` 的通道常量、消息类型保持强类型一致。
