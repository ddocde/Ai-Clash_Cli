#!/usr/bin/env python3
"""Exercise GNOME system proxy in a private D-Bus session and temporary dconf HOME.

Requires Linux, gsettings, dconf, dbus-run-session, Python GI/Gio and an existing
trusted Mihomo executable. Does not use the current user's desktop bus or config.
"""
import argparse
import hashlib
import http.server
import json
import os
import pathlib
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request


def run(args, *, success=True, timeout=25, env=None):
    result = subprocess.run([str(a) for a in args], capture_output=True, text=True, timeout=timeout, env=env)
    if success and result.returncode:
        raise RuntimeError(f'{args[0]} failed: {result.stderr.strip()}')
    return result


def settings():
    return run(['dconf', 'dump', '/system/proxy/']).stdout


def free_ports():
    sockets = [socket.socket() for _ in range(2)]
    try:
        for sock in sockets:
            sock.bind(('127.0.0.1', 0))
        return [sock.getsockname()[1] for sock in sockets]
    finally:
        for sock in sockets:
            sock.close()


def inner(binary, core, root):
    from gi.repository import Gio
    checks = []
    data = root / 'instance'
    other = root / 'other-instance'

    def cli(*args, directory=data, success=True):
        return run([binary, '--data-dir', directory, '--json', *args], success=success)

    def passed(label):
        checks.append({'check': label, 'result': 'passed'})

    # This is synthetic prior user state, including an unset HTTPS port.
    run(['gsettings', 'set', 'org.gnome.system.proxy', 'mode', 'none'])
    run(['gsettings', 'set', 'org.gnome.system.proxy.http', 'host', 'previous.invalid'])
    run(['gsettings', 'set', 'org.gnome.system.proxy.http', 'port', '8123'])
    run(['gsettings', 'set', 'org.gnome.system.proxy.http', 'use-authentication', 'true'])
    run(['gsettings', 'set', 'org.gnome.system.proxy.ftp', 'host', 'previous-ftp.invalid'])
    run(['gsettings', 'set', 'org.gnome.system.proxy.ftp', 'port', '8124'])
    run(['gsettings', 'set', 'org.gnome.system.proxy', 'ignore-hosts', "['localhost', '127.0.0.0/8', '::1', '*.internal.invalid']"])
    original = settings()
    unsupported = os.environ.copy()
    unsupported['XDG_CURRENT_DESKTOP'] = 'KDE'
    assert run([binary, '--data-dir', root/'unsupported', 'system-proxy', 'status'], env=unsupported, success=False).returncode != 0
    assert settings() == original
    assert not (root/'unsupported').exists()
    passed('unsupported desktop status fails without settings or data-directory changes')
    assert Gio.Settings.new('org.gnome.system.proxy.https').get_user_value('port') is None
    assert Gio.Settings.new('org.gnome.system.proxy.https').get_int('port') == 9443

    mixed, controller = free_ports()
    cli('config', '--mixed-port', mixed, '--controller-port', controller)
    cli('core', 'install', '--path', core)
    source = root / 'direct.yaml'
    source.write_text('mode: rule\nhosts:\n  clash-cli-validation.invalid: 127.0.0.1\nrules:\n  - MATCH,DIRECT\n')
    cli('profile', 'add', 'local', source)
    cli('profile', 'use', 'local')
    assert cli('system-proxy', 'on', success=False).returncode != 0
    assert settings() == original
    passed('offline core refuses activation without changing desktop settings')

    engine_log = (root / 'engine.log').open('w')
    engine = subprocess.Popen([str(binary), '--data-dir', str(data), 'run'], stdout=engine_log, stderr=engine_log)
    try:
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            if cli('status', success=False).returncode == 0:
                break
            time.sleep(0.15)
        else:
            raise RuntimeError('Engine did not become ready')

        run(['gsettings', 'set', 'org.gnome.system.proxy', 'mode', 'auto'])
        external = settings()
        assert cli('system-proxy', 'on', success=False).returncode != 0
        assert settings() == external
        run(['gsettings', 'set', 'org.gnome.system.proxy', 'mode', 'none'])
        passed('existing external automatic proxy is preserved and activation refused')

        cli('system-proxy', 'on')
        assert run(['gsettings', 'get', 'org.gnome.system.proxy', 'mode']).stdout.strip() == "'manual'"
        assert run(['gsettings', 'get', 'org.gnome.system.proxy.http', 'port']).stdout.strip() == str(mixed)
        assert run(['gsettings', 'get', 'org.gnome.system.proxy.http', 'use-authentication']).stdout.strip() == 'false'
        passed('real gsettings activation configures the running local proxy')

        resolver = Gio.ProxyResolver.get_default()
        for scheme in ['http', 'https']:
            result = resolver.lookup(f'{scheme}://clash-cli-validation.invalid/', None)
            assert result == [f'http://127.0.0.1:{mixed}'], result
        assert resolver.lookup('http://localhost/', None) == ['direct://']
        passed('GNOME application resolver picks HTTP and HTTPS proxy and bypasses localhost')

        class Origin(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.end_headers()
                self.wfile.write(b'clash-cli-system-proxy-ok')

            def log_message(self, *_):
                pass

        origin = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Origin)
        threading.Thread(target=origin.serve_forever, daemon=True).start()
        try:
            target = f'http://clash-cli-validation.invalid:{origin.server_port}/'
            proxy = resolver.lookup(target, None)[0]
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({'http': proxy}))
            with opener.open(target, timeout=10) as response:
                assert response.read() == b'clash-cli-system-proxy-ok'
        finally:
            origin.shutdown()
            origin.server_close()
        passed('HTTP request using desktop-resolved endpoint traverses actual Mihomo to local origin')

        enabled = settings()
        cli('system-proxy', 'on')
        assert settings() == enabled
        passed('repeated activation is idempotent')
        json.loads(cli('system-proxy', 'status').stdout)
        assert cli('system-proxy', 'off', directory=other, success=False).returncode != 0
        assert settings() == enabled
        passed('second data directory cannot release another instance desktop proxy')

        changed = str(mixed + 1 if mixed < 65535 else mixed - 1)
        run(['gsettings', 'set', 'org.gnome.system.proxy.http', 'port', changed])
        external = settings()
        assert cli('system-proxy', 'off', success=False).returncode != 0
        assert settings() == external
        run(['gsettings', 'set', 'org.gnome.system.proxy.http', 'port', str(mixed)])
        passed('external desktop edits are not overwritten by restore')

        engine.terminate()
        engine.wait(timeout=20)
        (data / 'state.json').write_text('{broken-core-state')
        cli('system-proxy', 'off')
        assert settings() == original
        assert Gio.Settings.new('org.gnome.system.proxy.https').get_user_value('port') is None
        assert Gio.Settings.new('org.gnome.system.proxy.https').get_int('port') == 9443
        passed('restore works with offline core and corrupt core state, retaining explicit values and unset keys under layered defaults')
        cli('system-proxy', 'off')
        assert settings() == original
        passed('repeated restore is harmless')
    finally:
        if engine.poll() is None:
            engine.terminate()
            engine.wait(timeout=20)
        engine_log.close()
    return {'result': 'passed', 'checks': checks, 'engine': run([core, '-v']).stdout.splitlines()[0], 'isolation': 'temporary HOME/XDG directories and private D-Bus session; synthetic DIRECT profile'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=pathlib.Path, required=True)
    parser.add_argument('--core', type=pathlib.Path, required=True)
    parser.add_argument('--report', type=pathlib.Path)
    parser.add_argument('--inside', type=pathlib.Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    args.binary = args.binary.resolve(strict=True)
    args.core = args.core.resolve(strict=True)
    if args.inside:
        print(json.dumps(inner(args.binary, args.core, args.inside), indent=2))
        return
    for command in ['dbus-run-session', 'gsettings', 'dconf']:
        if not shutil.which(command):
            raise SystemExit(f'Required command missing: {command}')
    before = hashlib.sha256(settings().encode()).digest()
    with tempfile.TemporaryDirectory(prefix='clash-cli-system-proxy-') as private:
        env = os.environ.copy()
        env.update(HOME=private, XDG_CONFIG_HOME=private+'/config', XDG_DATA_HOME=private+'/data', XDG_STATE_HOME=private+'/state', XDG_CACHE_HOME=private+'/cache', XDG_CURRENT_DESKTOP='GNOME', GSETTINGS_BACKEND='dconf')
        env.pop('DBUS_SESSION_BUS_ADDRESS', None)
        keyfiles = pathlib.Path(private) / 'default-keyfiles'
        keyfiles.mkdir()
        (keyfiles / 'defaults').write_text('[system/proxy/https]\nport=9443\n')
        database = pathlib.Path(private) / 'defaults.db'
        run(['dconf', 'compile', database, keyfiles])
        profile = pathlib.Path(private) / 'test-profile'
        profile.write_text(f'user-db:user\nfile-db:{database}\n')
        env['DCONF_PROFILE'] = str(profile)
        env['DISPLAY'] = ':99'  # Session metadata only; no X server is used.
        env.pop('SUDO_UID', None)
        env.pop('GSETTINGS_SCHEMA_DIR', None)
        env.pop('SUDO_USER', None)
        for key in list(env):
            if key.lower() in ['http_proxy', 'https_proxy', 'all_proxy', 'no_proxy']:
                env.pop(key)
        headless = run([args.binary, '--data-dir', pathlib.Path(private)/'uncreated', 'system-proxy', 'status'], env=env, success=False)
        assert headless.returncode != 0
        assert not (pathlib.Path(private)/'uncreated').exists()
        result = subprocess.run(['dbus-run-session', '--', sys.executable, str(pathlib.Path(__file__).resolve()), '--binary', str(args.binary), '--core', str(args.core), '--inside', private], env=env, capture_output=True, text=True, timeout=180)
        assert hashlib.sha256(settings().encode()).digest() == before, 'Host proxy settings changed'
        if result.returncode:
            raise SystemExit(result.stderr)
        report = json.loads(result.stdout)
        report['checks'].append({'check': 'headless status fails without creating a data directory', 'result': 'passed'})
        report['host_proxy_unchanged'] = True
        if args.report:
            args.report.write_text(json.dumps(report, indent=2)+'\n')
        print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
