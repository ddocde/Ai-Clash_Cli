# v0.1.3 Linux preview / Linux 预览版

Add desktop system proxy management for Linux GNOME-compatible sessions. / 新增 Linux GNOME 兼容桌面的系统代理管理。

```sh
clash-cli system-proxy on
clash-cli system-proxy status
clash-cli system-proxy off
```

Run without sudo, in your desktop session, using the same data directory as the running engine. HTTP/HTTPS/SOCKS use the configured mixed port. Activation checks the managed core and preserves original settings; deactivation restores explicit and unset values, including when the core is offline. Cross-instance ownership and external-change checks prevent silent proxy takeover.

在桌面用户会话中使用，不要 sudo。开启前检查内核并备份原设置，关闭时恢复；拒绝覆盖其他客户端的系统代理或外部修改。停止内核前先关闭系统代理，设置不会随进程退出自动清除。

GNOME system proxy is separate from TUN, routing mode and environment variables. Applications must follow desktop proxy settings. Headless SSH, KDE, Windows and macOS native system-proxy backends are not supported by this release. / 纯 SSH 无桌面环境请继续使用 env、exec 或 TUN；KDE/Windows/macOS 系统代理后端尚未实现。

## Offline packages / 离线包

Linux x86_64 and ARM64 archives include the static CLI, pinned Mihomo v1.19.34, upstream license and corresponding source. Check SHA256SUMS, extract the whole archive and run `./clash-cli core install` without network access.

## Validation / 验证

62 Rust tests, strict Clippy, 90 documented commands and 12 isolated integration checks passed locally. See [system-proxy acceptance](https://github.com/ddocde/Ai-Clash_Cli/blob/main/docs/validation/system-proxy.md) for isolated D-Bus/dconf settings, application resolver and real-core HTTP checks. No existing desktop proxy settings were changed. The release workflow checks Linux/macOS/Windows compilation and tests, then real-core offline installation/proxy/rollback smoke tests for both Linux architectures.

Earlier [TUN/startup acceptance](https://github.com/ddocde/Ai-Clash_Cli/blob/main/docs/validation/startup-recovery.md) remains applicable to its documented environments. Physical host boot, native IPv6 uplink, broader protocol samples, long load and native Windows/macOS integration remain pending. This release remains a prerelease.
