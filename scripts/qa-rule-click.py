"""Measure a native Demo click to observed track color; no service commands."""
import argparse
import ctypes
import os
import subprocess
import time
from pathlib import Path
from statistics import median
from PIL import ImageGrab
import win32api, win32gui, win32process, win32con


def shot(hwnd):
    return ImageGrab.grab(window=hwnd).convert('RGB')


def track(im, rgb):
    # First rule switch in the right-hand detail pane, scan for solid track fill.
    w, h = im.size
    px = im.load()
    for y in range(int(h*.20), int(h*.85)):
        for x in range(int(w*.88), w-24):
            if px[x,y] == rgb and all(px[x+i,y] == rgb for i in (3,7,14,20)):
                return x+12, y+8
    return None


def run(exe):
    env = {k:v for k,v in os.environ.items() if not k.upper().startswith('FWMON_')}
    env.update(FWMON_DEMO='1', FWMON_DEMO_NOMODAL='1', FWMON_SELECT='chrome.exe')
    with subprocess.Popen([str(exe)],env=env) as p:
        initial_cursor = win32gui.GetCursorPos()
        try:
            off, on = (76,83,76), (109,163,122)
            hwnd = pos = None
            limit=time.monotonic()+15
            while time.monotonic()<limit:
                wins=[]
                win32gui.EnumWindows(lambda h,_: wins.append(h) if win32gui.IsWindowVisible(h) and win32process.GetWindowThreadProcessId(h)[1]==p.pid and win32gui.GetWindowText(h) else None,None)
                if wins:
                    hwnd=wins[0]; pos=track(shot(hwnd),off)
                    if pos: break
                time.sleep(.1)
            assert pos, 'No switch on Chrome detail'
            win32gui.SetWindowPos(hwnd,win32con.HWND_TOPMOST,0,0,0,0,win32con.SWP_NOSIZE|win32con.SWP_NOMOVE)
            time.sleep(.4)
            pos = track(shot(hwnd), off)
            assert pos, 'Chrome switch unavailable after startup'
            times=[]
            for i in range(10):
                # Winit samples the actual desktop cursor. Verify its target before clicking.
                x,y=pos
                if (i//2)%2==0: x-=52
                screen = win32gui.ClientToScreen(hwnd,(x,y))
                win32api.SetCursorPos(screen)
                time.sleep(.08)
                assert win32gui.WindowFromPoint(screen)==hwnd and win32gui.GetCursorPos()==screen, 'Unexpected target'
                win32api.mouse_event(win32con.MOUSEEVENTF_LEFTDOWN,0,0)
                time.sleep(.045)
                t=time.perf_counter(); win32api.mouse_event(win32con.MOUSEEVENTF_LEFTUP,0,0)
                want=off if i%2 else on
                while time.perf_counter()-t < 1.5:
                    # Sample the same physical widget, not a similarly colored preference below.
                    im=shot(hwnd); xx,yy=pos; roi=im.crop((xx-16,yy-10,xx+22,yy+12))
                    if dict((c,n) for n,c in roi.getcolors(roi.width*roi.height)).get(want,0)>50:
                        times.append((time.perf_counter()-t)*1000); break
                    time.sleep(.008)
                else: raise AssertionError(f'No visible transition for click {i+1} at {x},{y}, track {pos}')
            print(f'Demo HWND clicks: {len(times)}/10; release-to-captured-frame ms: median={median(times):.1f}, max={max(times):.1f}; includes screenshot capture')
        finally:
            win32api.SetCursorPos(initial_cursor)
            if p.poll() is None: p.terminate()
            p.wait(timeout=5)


if __name__=='__main__':
    ap=argparse.ArgumentParser(); ap.add_argument('--exe',type=Path,required=True); args=ap.parse_args()
    if not ctypes.windll.user32.SetThreadDpiAwarenessContext(ctypes.c_void_p(-4)): raise OSError('DPI context')
    run(args.exe.resolve(strict=True))
