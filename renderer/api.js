'use strict';

/**
 * Tauri 适配层：在渲染进程里提供与原 Electron preload 完全一致的 `window.api`。
 *
 * 原 preload.js 通过 contextBridge + ipcRenderer 暴露 40 多个方法；
 * 这里用 Tauri 2 的全局 API（withGlobalTauri）把同名方法映射到 Rust 命令 / 事件，
 * 因此 app.js / screensaver.js 一行都不用改。
 */
(function () {
  const T = window.__TAURI__;
  if (!T) {
    console.error('[api] window.__TAURI__ 不存在：请确认 tauri.conf.json 开启了 withGlobalTauri');
    return;
  }
  const invoke = T.core.invoke;
  const listen = T.event.listen;

  // 事件订阅：与 ipcRenderer.on 同语义，回调用 (payload) => void
  const on = (name, cb) => {
    listen(name, (e) => {
      try { cb(e.payload); } catch (err) { console.error('[api] event ' + name, err); }
    }).catch((err) => console.error('[api] listen ' + name, err));
  };

  window.api = {
    // —— 游戏库 ——
    scanGames: () => invoke('games_scan'),
    getGames: () => invoke('games_get'),
    launchGame: (id, args) => invoke('game_launch', { id, args: args ?? null }),
    onLaunchStatus: (cb) => on('launch:status', cb),

    // —— 存档目录 ——
    getSaveDirs: (id) => invoke('game_save_dirs', { id }),
    openSaveDir: (id, target) => invoke('game_open_save_dir', { id, target: target ?? null }),
    searchSaveOnline: (id, engine) => invoke('game_search_save_online', { id, engine: engine ?? null }),

    // —— 单游戏配置 / 手动添加 / 删除 ——
    setGameConfig: (id, patch) => invoke('game_set_config', { id, patch }),
    addManualGame: (game) => invoke('game_add_manual', { game }),
    removeGame: (id) => invoke('game_remove', { id }),

    // —— 文件对话框 ——
    selectImage: () => invoke('dialog_select_image'),
    selectExe: () => invoke('dialog_select_exe'),
    selectFolder: () => invoke('dialog_select_folder'),

    // —— 设置 ——
    getSettings: () => invoke('settings_get'),
    setSettings: (patch) => invoke('settings_set', { patch }),

    // —— 系统 ——
    openFolder: (p) => invoke('shell_open_folder', { path: p }),
    openExternal: (url) => invoke('shell_open_external', { url }),
    toggleFullscreen: () => invoke('window_toggle_fullscreen'),
    setFullscreen: (on) => invoke('window_set_fullscreen', { on: !!on }),

    // —— 元数据 / 信息库 ——
    queryMetadata: (appid, force) => invoke('metadata_query', { appid: String(appid), force: !!force }),
    getMetadataLibrary: () => invoke('metadata_library'),
    localizeNames: () => invoke('metadata_localize_now'),
    getMetadataStats: () => invoke('metadata_stats'),
    searchBackgrounds: (term) => invoke('metadata_search_backgrounds', { term: term ?? '' }),

    // —— 文件夹扫描 + 批量添加 ——
    scanFolder: (folder) => invoke('folder_scan', { folder }),
    addGames: (list) => invoke('game_add_games', { list }),

    // —— 隐藏 / 恢复 / 隐藏列表 ——
    hideGame: (id) => invoke('game_hide', { id }),
    unhideGame: (id) => invoke('game_unhide', { id }),
    getHiddenGames: () => invoke('game_hidden_list'),

    // —— DLC ——
    getDlc: (id, opts) => invoke('game_dlc', { id, opts: opts ?? null }),
    setDlcManual: (id, map) => invoke('game_set_dlc_manual', { id, map }),

    // —— 内存 ——
    getMemoryInfo: () => invoke('app_memory_info'),
    trimMemory: () => invoke('app_trim_memory'),

    // —— 电源菜单 ——
    restartApp: () => invoke('power_restart'),
    quitApp: () => invoke('power_quit'),
    shutdown: (seconds) => invoke('power_shutdown', { seconds: seconds ?? null }),
    cancelShutdown: () => invoke('power_cancel_shutdown'),

    // —— 音频输出通道 ——
    listAudioDevices: () => invoke('audio_list'),
    applyAudioDevice: (deviceId) => invoke('audio_apply', { deviceId: deviceId ?? '' }),

    // —— 主进程 → 渲染层事件 ——
    onMemoryTrim: (cb) => on('memory:trim', cb),
    onMemoryRestore: (cb) => on('memory:restore', cb),
    onToBigScreen: (cb) => on('window:toBigScreen', cb),
    onGamesUpdated: (cb) => on('games:updated', cb)
  };
})();
