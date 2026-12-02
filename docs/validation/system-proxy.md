# GNOME system proxy acceptance

The v0.1.3 feature manages the current user's GNOME desktop proxy settings with `system-proxy on|off|status`. It does not require TUN or root. Supported applications consult desktop settings; browser extensions and independent browser configuration can override them. See GNOME's [proxy configuration guide](https://help.gnome.org/gnome-help/net-proxy.html) and [session D-Bus requirements](https://help.gnome.org/system-admin-guide/gsettings-browse.html).

## Reproduce from a source checkout

On Linux with `gsettings`, `gdbus`, `dconf`, `dbus-run-session`, Python GI/Gio and an existing trusted Mihomo executable:

```sh
python3 scripts/test_system_proxy.py --binary target/debug/clash-cli --core /absolute/path/to/mihomo --report /tmp/system-proxy-report.json
```

On Ubuntu the relevant packages include `libglib2.0-bin`, `dconf-cli`, `dbus`, `gsettings-desktop-schemas`, `glib-networking` and `python3-gi`. Use `/usr/bin/python3` if an alternate Python installation cannot import GI. Production CLI use requires the GNOME command-line tools and session bus; Python/GI is only used by the acceptance script.

The script starts a private D-Bus session with temporary HOME/XDG directories and synthetic GNOME session metadata; it requires no X server, subscription, node credentials or external network traffic. It configures a separate Mihomo process with a DIRECT-only profile and temporary listener ports. A local HTTP origin is reached through the proxy using a synthetic `.invalid` hostname resolved by that engine's hosts map. Proxy URLs come from the actual GNOME application resolver rather than hardcoded test proxy assignments. This verifies desktop proxy discovery and forwarding, not a graphical browser window or every browser's settings.

A compiled read-only dconf defaults database supplies an HTTPS port while leaving the user value unset. GI `get_user_value()` verifies that restoring the proxy removes the temporary user override rather than saving that default as an explicit value. See the [GSettings user-value contract](https://docs.gtk.org/gio/method.Settings.get_user_value.html) and [layered dconf profiles](https://teams.pages.gitlab.gnome.org/websites/help.gnome.org/system-admin-guide/dconf-profiles.html).

The host's proxy settings are read only to compare hashes before and after the isolated run. Neither values nor credentials are included in the report. The private session, synthetic configuration and engine are removed after testing.

## Observed results

The [sanitized report](system-proxy-report.json) records **12 passing checks** covering activation, prior-state restoration, resolver/HTTP traffic, external proxy refusal, repeated on/off, cross-instance ownership and external edit conflict checks. The local run uses the available Mihomo v1.19.4 executable, without reading its desktop client's private settings. Release automation repeats this script against the verified bundled v1.19.34 core on Linux x86_64 and ARM64.

Core unit tests additionally inject write/rollback failures and interrupted recovery, and check ownership, lock exclusion, private state and unsupported environments. Local desktop testing supplements the [previous TUN/startup evidence](startup-recovery.md).

## Supported scope and limits

Run as the desktop user, without sudo, in a GNOME-compatible Linux session with session bus access. `on` needs this data directory's authenticated live core and mixed listener; `off` must work after the core stops, including if core state becomes unreadable. The original proxy settings live in a separate private user-level recovery snapshot. Keep that snapshot until restoration succeeds.

Another client's enabled manual/PAC proxy is not silently replaced. A changed desktop setting or different managed owner produces a conflict; switch off the original owner before switching clients. Restore the managed value after an external edit before retrying `off`. Do not delete a recovery snapshot to bypass an error.

The desktop proxy persists across process exit: call `system-proxy off` before stopping the engine. It is not tied to service autostart or TUN lifetime. KDE, Windows and macOS native proxy backends remain planned. Remote SSH without a desktop session uses `env`, `exec` or TUN; it cannot set another computer's browser proxy.

中文说明：该测试使用独立 D-Bus、临时桌面配置和独立内核，验证系统代理设置、真实应用代理解析、实际 HTTP 转发、原设置恢复及冲突保护；不会修改当前桌面代理。测试不等同于所有图形浏览器均已验收。系统代理仅覆盖遵循桌面代理的应用，停止内核前应先关闭；无桌面服务器继续使用 env、exec 或 TUN。
