const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('gs', {
  enterInput: () => ipcRenderer.invoke('gs:enter-input'),
  exitInput: () => ipcRenderer.invoke('gs:exit-input'),
  setPassThrough: (v) => ipcRenderer.invoke('gs:set-pass-through', v),
  getMainState: () => ipcRenderer.invoke('gs:get-state'),
  log: (line) => ipcRenderer.send('gs:log', String(line)),
});
