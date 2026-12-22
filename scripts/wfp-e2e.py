#!/usr/bin/env python3
"""WFP 真实拦截端到端验收。

对一份 curl.exe 的临时副本（fwtest.exe）走完整一圈：
  基线连通 → 通过管道发送 block → 快照确认 desired/effective → 再次连接必须失败
  → 发送 unblock → 快照确认撤销 → 连接恢复 → rules.json 与开始时逐字节一致。

注意：过滤器显式排除 loopback 标记（firewall.rs 的 FWPM_CONDITION_FLAG_IS_LOOPBACK
未置位才匹配），连本机自己的 IP 也算 loopback，所以目标必须是外部地址。

不碰用户真实规则：只对临时副本操作，结束校验 rules.json 的 sha256。
管道是单客户端，运行前请先关掉 GUI；服务必须是运行中的 Skynet-Firewall.exe run。

用法: python scripts/wfp-e2e.py [--keep]
退出码 0 = 全部 PASS，1 = 有失败（会尽力 unblock）。
"""
import argparse
import ctypes
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

PIPE = r"\\.\pipe\skynet-firewall"
RULES = r"C:\ProgramData\SkynetFirewall\rules.json"
CURL = r"C:\Windows\System32\curl.exe"

GENERIC_READ = 0x80000000
GENERIC_WRITE = 0x40000000
OPEN_EXISTING = 3

k32 = ctypes.windll.kernel32
k32.CreateFileW.restype = ctypes.c_void_p
k32.CreateFileW.argtypes = [ctypes.c_wchar_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_void_p,
                            ctypes.c_ulong, ctypes.c_ulong, ctypes.c_void_p]
k32.ReadFile.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_ulong,
                         ctypes.POINTER(ctypes.c_ulong), ctypes.c_void_p]
k32.ReadFile.restype = ctypes.c_int
k32.WriteFile.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_ulong,
                          ctypes.POINTER(ctypes.c_ulong), ctypes.c_void_p]
k32.WriteFile.restype = ctypes.c_int
k32.PeekNamedPipe.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_ulong,
                              ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_ulong),
                              ctypes.POINTER(ctypes.c_ulong)]
k32.CloseHandle.argtypes = [ctypes.c_void_p]


class Pipe:
    def __init__(self):
        self.h = k32.CreateFileW(PIPE, GENERIC_READ | GENERIC_WRITE, 0, None, OPEN_EXISTING, 0, None)
        if self.h in (None, 0xFFFFFFFFFFFFFFFF, -1):
            raise SystemExit("open pipe failed (service not running, or GUI still connected?)")
        self.buf = bytearray()

    def send(self, obj):
        data = (json.dumps(obj, ensure_ascii=False) + "\n").encode("utf-8")
        n = ctypes.c_ulong(0)
        ok = k32.WriteFile(ctypes.c_void_p(self.h), data, len(data), ctypes.byref(n), None)
        if not ok or n.value != len(data):
            raise RuntimeError("pipe write failed")

    def _pump(self):
        avail = ctypes.c_ulong(0)
        if not k32.PeekNamedPipe(ctypes.c_void_p(self.h), None, 0, None, ctypes.byref(avail), None):
            raise RuntimeError("pipe closed by service")
        if avail.value == 0:
            return False
        buf = ctypes.create_string_buffer(min(avail.value, 1 << 20))
        got = ctypes.c_ulong(0)
        if not k32.ReadFile(ctypes.c_void_p(self.h), buf, len(buf), ctypes.byref(got), None) or not got.value:
            raise RuntimeError("pipe read failed")
        self.buf += buf.raw[:got.value]
        return True

    def snapshot(self, timeout=5.0):
        """读到下一条完整 JSON 快照为止。"""
        deadline = time.time() + timeout
        while time.time() < deadline:
            if b"\n" not in self.buf and not self._pump():
                time.sleep(0.02)
                continue
            if b"\n" in self.buf:
                line, _, rest = self.buf.partition(b"\n")
                self.buf = bytearray(rest)
                if line.strip():
                    try:
                        return json.loads(line)
                    except json.JSONDecodeError:
                        continue
        raise TimeoutError("no snapshot within %.1fs" % timeout)

    def wait_rule(self, key, desired, timeout=8.0):
        """等快照里的 rule_state 达到期望值，返回 (app_or_None, snap)。"""
        deadline = time.time() + timeout
        last = None
        while time.time() < deadline:
            snap = self.snapshot(timeout=max(0.2, deadline - time.time()))
            last = snap
            app = next((a for a in snap.get("apps") or [] if a.get("key") == key), None)
            rs = (app or {}).get("rule_state") or {}
            if desired is True and rs.get("desired") is True:
                return app, snap
            if desired is False and (app is None or rs.get("desired") is not True):
                return app, snap
        return None, last

    def close(self):
        try:
            k32.CloseHandle(ctypes.c_void_p(self.h))
        except Exception:
            pass


def curl_probe(fwtest, url):
    t0 = time.time()
    r = subprocess.run(
        [fwtest, "-s", "-k", "-o", "NUL", "-w", "%{http_code}", "--max-time", "5",
         "--noproxy", "*", url],
        capture_output=True, text=True, timeout=20,
    )
    return r.returncode, (r.stdout or "").strip(), int((time.time() - t0) * 1000), (r.stderr or "").strip()


# 按顺序挑第一个基线能连上的外部目标（TCP 建链成功，任何 HTTP 状态都算通）。
CANDIDATES = [
    ("http://192.168.3.1/", "网关 HTTP"),
    ("https://192.168.3.1/", "网关 HTTPS"),
    ("https://223.5.5.5/", "AliDNS 443"),
    ("https://1.1.1.1/", "Cloudflare 1.1.1.1"),
    ("https://8.8.8.8/", "Google DNS 443"),
    ("http://www.msftconnecttest.com/connecttest.txt", "Windows 连通性探测"),
]


def pick_target(fwtest):
    for url, label in CANDIDATES:
        rc, code, ms, _err = curl_probe(fwtest, url)
        if rc == 0:
            return url, label, code, ms
    return None, None, None, None


def sha(path):
    return hashlib.sha256(open(path, "rb").read()).hexdigest()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--keep", action="store_true", help="保留临时目录")
    ap.add_argument("--workdir", default=None,
                    help="fwtest.exe 的临时目录（默认系统 TEMP；路径里带 8.3 短名时 WFP 匹配不到，建议给普通长路径）")
    args = ap.parse_args()

    ok_all = True

    def check(cond, ok_msg, fail_msg):
        nonlocal ok_all
        print(("PASS " if cond else "FAIL ") + (ok_msg if cond else fail_msg))
        if not cond:
            ok_all = False
        return cond

    work = tempfile.mkdtemp(prefix="wfp-e2e-", dir=args.workdir)
    fwtest = os.path.join(work, "fwtest.exe")
    shutil.copyfile(CURL, fwtest)
    key = fwtest + "#0"

    rules_before = sha(RULES) if os.path.exists(RULES) else None
    rules_count_before = len(json.load(open(RULES, encoding="utf-8"))["rules"]) if rules_before else -1

    url, label, code, ms = pick_target(fwtest)
    if url is None:
        print("FAIL 找不到可用的外部基线目标（网络不通？）")
        shutil.rmtree(work, ignore_errors=True)
        return 1
    check(True, f"基线：{label} {url} 可连（HTTP {code or '-'}，{ms} ms）", "")

    pipe = None
    try:
        pipe = Pipe()
        pipe.snapshot()  # 先丢掉一帧旧快照
        t0 = time.time()
        pipe.send({"type": "block", "key": key})
        app, snap = pipe.wait_rule(key, True)
        rs = (app or {}).get("rule_state") or {}
        check(app is not None and rs.get("desired") is True and rs.get("effective") is True,
              f"阻断生效：desired={rs.get('desired')} effective={rs.get('effective')} "
              f"blocked={app.get('blocked') if app else None}（{int((time.time() - t0) * 1000)} ms）",
              f"阻断未生效：app={app is not None} rule_state={rs} snap.error={snap.get('error') if snap else None}")

        rc2, code2, ms2, err2 = curl_probe(fwtest, url)
        # WFP 在 ALE_AUTH_CONNECT 直接拒绝 → curl 拿不到连接（rc=7 Failed to connect）
        check(rc2 != 0,
              f"被阻断的进程连不通（curl rc={rc2}，{ms2} ms，{err2[:60]}）",
              f"阻断后仍能连通：rc={rc2} code={code2}（规则没真正拦截）")

        t0 = time.time()
        pipe.send({"type": "unblock", "key": key})
        app2, _snap2 = pipe.wait_rule(key, False)
        rs2 = (app2 or {}).get("rule_state") or {}
        check(rs2.get("desired") is not True,
              f"解除阻断：desired={rs2.get('desired')}（{int((time.time() - t0) * 1000)} ms）",
              f"解除未生效：rule_state={rs2}")

        rc3, code3, ms3, err3 = curl_probe(fwtest, url)
        check(rc3 == 0, f"解除后恢复连通（HTTP {code3}，{ms3} ms）",
              f"解除后仍连不通：rc={rc3} code={code3} err={err3}")
    except Exception as e:  # noqa: BLE001
        check(False, "", f"管道交互异常：{e}")
        if pipe is not None:
            try:
                pipe.send({"type": "unblock", "key": key})
                time.sleep(0.8)
            except Exception:
                pass
    finally:
        if pipe is not None:
            pipe.close()

    # 规则文件应回到原样（服务端落盘可能有几十毫秒延迟）
    for _ in range(30):
        if sha(RULES) == rules_before:
            break
        time.sleep(0.1)
    after = sha(RULES) if os.path.exists(RULES) else None
    try:
        cnt = len(json.load(open(RULES, encoding="utf-8"))["rules"])
    except Exception:
        cnt = -1
    check(after == rules_before, f"rules.json 与开始时一致（{cnt} 条规则）",
          f"rules.json 变了：{rules_count_before} → {cnt} 条，sha {str(rules_before)[:12]} → {str(after)[:12]}；"
          f"备份位于 D:/Programs/hermes/cache/scratch/rules-backup-before-deploy.json")

    if not args.keep:
        shutil.rmtree(work, ignore_errors=True)
    print("RESULT:", "PASS" if ok_all else "FAIL")
    return 0 if ok_all else 1


if __name__ == "__main__":
    sys.exit(main())
