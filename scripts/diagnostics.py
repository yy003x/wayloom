import http.client
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import time
from urllib.parse import urlsplit


ROOT = Path(__file__).resolve().parents[1]
CLI = Path(sys.argv[2]) if len(sys.argv) > 2 else Path.home() / ".wayloom/bin/wayloom"


def controller(*args):
    return json.loads(subprocess.check_output([CLI, *args], timeout=10))


def destination(url):
    parsed = urlsplit(url)
    if (parsed.scheme not in ("http", "https") or not parsed.hostname or
            parsed.username is not None or any(c.isspace() or ord(c) < 32 for c in url)):
        raise ValueError("请指定不含凭据的 HTTP(S) URL")
    host = parsed.hostname.encode("idna").decode("ascii")
    return parsed.scheme, host, parsed.port or (443 if parsed.scheme == "https" else 80)


def trace(url, mixed_port=None):
    scheme, host, port = destination(url)
    authority = f"[{host}]:{port}" if ":" in host else f"{host}:{port}"
    endpoint = ("127.0.0.1", mixed_port) if mixed_port else (host, port)
    with socket.create_connection(endpoint, timeout=6) as conn:
        if mixed_port:
            conn.sendall(f"CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n".encode("ascii"))
            response = http.client.HTTPResponse(conn, method="CONNECT")
            response.begin()
            if response.status != 200:
                raise RuntimeError(f"mixed CONNECT 返回 HTTP {response.status}")
            response.close()
        # 保持这个连接可观察。无需下载网页，也不会把其他客户端对同一域名的访问算作探测结果。
        if scheme == "https":
            wire = ssl.MemoryBIO()
            tls = ssl.create_default_context().wrap_bio(ssl.MemoryBIO(), wire, server_hostname=host)
            try:
                tls.do_handshake()
            except ssl.SSLWantReadError:
                conn.sendall(wire.read())
        else:
            conn.sendall(f"HEAD / HTTP/1.1\r\nHost: {authority}\r\n".encode("ascii"))
        source_port = str(conn.getsockname()[1])
        peer = conn.getpeername()[0]
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            for record in controller("connections").get("connections") or []:
                meta = record.get("metadata") or {}
                if str(meta.get("sourcePort")) != source_port or str(meta.get("destinationPort")) != str(port):
                    continue
                name = (meta.get("host") or "").lower().rstrip(".")
                addr = meta.get("destinationIP")
                matches = name == host.lower().rstrip(".") or addr == host or (not mixed_port and addr == peer)
                if matches and meta.get("network") == "tcp" and record.get("chains"):
                    return record["chains"]
            time.sleep(0.12)
    raise RuntimeError("控制端未观察到本次连接的出口")


def http_check(url, mixed_port=None):
    destination(url)
    args = (["--noproxy", "", "--proxy", f"http://127.0.0.1:{mixed_port}"]
            if mixed_port else ["--noproxy", "*"])
    code = subprocess.check_output(["/usr/bin/curl", "-q", "--globoff", "--silent", "--show-error",
                                    "--connect-timeout", "5", "--max-time", "20", *args,
                                    "-o", "/dev/null", "-w", "%{http_code}", "--", url], text=True)
    if not 200 <= int(code) < 400:
        raise RuntimeError(f"HTTP {code}")
    return f"HTTP {code}"


def diagnostic_targets(state, explicit):
    checks = state.get("tun_checks") or {}
    if not checks and not explicit:
        checks = controller("profile").get("tun_checks") or {}
    public_url = checks.get("public_url", "https://www.apple.com/robots.txt")
    rule_mode = state.get("mode", "rule") == "rule"
    # 企业切换不一定重启代理，旧会话的地址不能继续用于新企业。
    company_url = controller("company-probe-url") if rule_mode and not explicit else None
    url = explicit or company_url or public_url
    return checks, public_url, rule_mode, url, bool(company_url and state["corplink_nodes"])


def main():
    state = controller("status", "--json")
    tun = state.get("tun")
    if tun is None:
        print(f"无法确认系统 TUN 状态（{state.get('tun_error') or '控制端未返回路由状态'}）", file=sys.stderr, flush=True)
        if sys.argv[1] == "trace":
            return False
    checks, public_url, rule_mode, url, check_corplink = diagnostic_targets(state, os.environ.get("CORPLINK_CHECK_URL"))
    destination(url)
    if sys.argv[1] == "trace":
        if not state["ready"]:
            raise RuntimeError("sing-box 未就绪，请执行 make status")
        via = "TUN" if tun else f'mixed {state["mixed_port"]}'
        chain = trace(url, None if tun else state["mixed_port"])
        print(" → ".join([via, destination(url)[1], *reversed(chain)]))
        return True

    results = []

    def check(label, run):
        try:
            print(f"{label}  {run()}", flush=True)
            results.append(True)
        except (OSError, subprocess.SubprocessError, ValueError, RuntimeError, http.client.HTTPException) as err:
            print(f"{label}  失败（{err}）", flush=True)
            results.append(False)

    def corplink():
        proc = subprocess.run(["/bin/bash", ROOT / "scripts/corplink/check.sh", "check"],
                              env={**os.environ, "CORPLINK_CHECK_URL": url},
                              capture_output=True, text=True, timeout=40)
        if proc.returncode:
            raise RuntimeError((proc.stderr or proc.stdout).strip())
        return proc.stdout.strip()

    def actual_route(port=None):
        chain = trace(url, port)
        path = " → ".join(reversed(chain))
        if check_corplink and chain[0] not in state["corplink_nodes"]:
            raise RuntimeError(f"实际出口 {path}，公司验收目标应经过本机飞连 1080")
        return path

    if check_corplink:
        check("飞连 SOCKS5 1080", corplink)
    if not state["ready"]:
        print(f'sing-box {state["state"]}，无法验收 mixed 和 TUN')
        return False
    port = state["mixed_port"]
    check(f"mixed {port}", lambda: http_check(url, port))
    check("mixed 实际出口", lambda: actual_route(port))
    if tun is None:
        return False
    if tun:
        check("系统 TUN 目标访问", lambda: http_check(url))
        check("系统 TUN 实际出口", actual_route)
        def probe(target):
            response = http_check(target)
            path = " → ".join(reversed(trace(target)))
            return f"{response}  {path}"

        targets = [("国外", checks.get("overseas_url")), ("国内", checks.get("domestic_url"))] if rule_mode else []
        targets.append(("其他", public_url))
        for label, target in targets:
            if target and target != url:
                check(f"系统 TUN {label}访问", lambda: probe(target))
    else:
        print("系统 TUN 已关闭，跳过整机流量验收")
    return all(results)


if __name__ == "__main__":
    try:
        sys.exit(0 if main() else 1)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError, http.client.HTTPException) as exc:
        sys.exit(str(exc))
