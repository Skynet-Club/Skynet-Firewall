"""Capture native 150% demo frames. See GUI-QA.md before running."""
import argparse
import ctypes
from itertools import groupby
import os
from pathlib import Path
import subprocess
import tempfile
import time

from PIL import Image, ImageGrab
import win32api
import win32gui
import win32process

REPO = Path(__file__).resolve().parents[1]
SCENES = ('main', 'detail', 'sensors', 'mini')
DEADLINE = 25


def validate(im, scene):
    """Check scene landmarks, not a full-image checksum (live graphs animate)."""
    w, h = im.size

    def require(ok, why):
        if not ok:
            raise ValueError(f'{scene} {w}x{h}: {why}')

    def counts(box, predicate):
        roi = im.crop(tuple(round(n * (w, h)[i % 2]) for i, n in enumerate(box)))
        return sum(n for n, rgb in roi.getcolors(roi.width * roi.height) if predicate(*rgb))

    bright = lambda r, g, b: max(r, g, b) > 120
    green = lambda r, g, b: g > 100 and g > max(r, b) + 15
    if scene == 'mini':
        require(im.size == (408, 198), 'not a native 272x132 logical matchbox')
        leds = counts((0, 0, 1, .45), green)
        trace = counts((.05, .50, .95, .95), green)
        require(leds > 150 and trace > 30, 'missing green readouts or waveform')
        return f'green_readout={leds}, green_trace={trace}'

    require(im.size == (1920, 1290), 'expected 1280x860 logical main viewport at 144 DPI')
    if scene == 'sensors':
        # Card interiors span the usual list/detail split; gutters interrupt them.
        ys = range(round(h*.12), round(h*.82))
        def stripe(y):
            left = im.getpixel((round(w*.60), y))
            return left if left == im.getpixel((round(w*.90), y)) else None
        bands = [color for color, rows in groupby(ys, key=stripe)
                 if color and sum(1 for _ in rows) >= 40]
        repeats = max((bands.count(c) for c in set(bands)), default=0)
        text = counts((.015, .14, .40, .73), bright)
        require(repeats >= 4 and text > 1500, 'missing stacked full-width sensor cards or labels')
        return f'repeated_card_bands={repeats}, label_pixels={text}'

    # Both network views have the red blocked-app row. Only the pinned Chrome
    # pane has populated, colored endpoint rows below the connection toolbar.
    blocked = counts((.10, .25, .67, .73), lambda r,g,b: r > g+12 and abs(g-b)<5 and 45<r<110)
    labels = counts((.04, .28, .65, .72), bright)
    endpoints = counts((.75, .83, .98, .965), green)
    require(blocked > 4000 and labels > 4000, 'missing demo app table or blocked row')
    require(endpoints < 50 if scene == 'main' else endpoints > 500,
            f'unexpected connection list: {endpoints} green endpoint pixels')
    return f'blocked_row={blocked}, table_text={labels}, green_endpoints={endpoints}'


def windows(pid):
    result = []
    def visit(hwnd, _):
        if (win32process.GetWindowThreadProcessId(hwnd)[1] == pid
                and win32gui.IsWindowVisible(hwnd) and win32gui.GetWindowText(hwnd)):
            result.append(hwnd)
    win32gui.EnumWindows(visit, None)
    return result


def capture(exe, out, scene):
    path = out / f'{scene}.candidate.png'
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith('FWMON_')}
    env.update(FWMON_DEMO='1', FWMON_DEMO_NOMODAL='1', FWMON_QA_BLINK='1')
    if scene == 'mini':
        env.update(FWMON_QA_MINI='1', FWMON_QA_KEEP='1')  # QA_SHOT would fire before the resize.
    else:
        env['FWMON_QA_SHOT'] = str(path)
        if scene == 'sensors':
            env['FWMON_QA_VIEW'] = 'sensors'
        else:
            env['FWMON_SELECT'] = 'notepad.exe' if scene == 'main' else 'chrome.exe'

    end = time.monotonic() + DEADLINE
    dpi = None
    source_monitor = None
    dock = ''
    with subprocess.Popen([str(exe)], cwd=out, env=env) as child:
        try:
            while child.poll() is None:
                if time.monotonic() >= end:
                    raise RuntimeError(f'{scene}: timed out waiting for demo frame')
                for hwnd in windows(child.pid):
                    try:
                        _, _, w, h = win32gui.GetClientRect(hwnd)
                    except win32gui.error:  # Window closed between enumeration and query.
                        continue
                    if w < 100 or h < 60:
                        continue
                    dpi = ctypes.windll.user32.GetDpiForWindow(hwnd)
                    if dpi != 144:
                        raise RuntimeError(f'{scene}: window DPI={dpi}, set its display to 150%')
                    if scene == 'mini' and w > 600:
                        source_monitor = win32api.MonitorFromWindow(hwnd, 2)
                    if scene == 'mini' and (w, h) == (408, 198):
                        # Window-only capture (never fall back to desktop pixels).
                        im = ImageGrab.grab(window=hwnd).convert('RGB')
                        try:
                            validate(im, scene)
                        except ValueError:
                            continue  # Resize can precede first paint.
                        if source_monitor is None:
                            raise RuntimeError('mini: did not observe the originating main window')
                        work = win32api.GetMonitorInfo(source_monitor)['Work']
                        left, top = win32gui.ClientToScreen(hwnd, (0, 0))
                        right_gap, bottom_gap = work[2] - left - w, work[3] - top - h
                        expected = round(18 * dpi / 96)
                        dock = f'work={work} origin=({left},{top}) gaps=({right_gap},{bottom_gap})px expected={expected}px'
                        if abs(right_gap-expected) > 1 or abs(bottom_gap-expected) > 1:
                            if time.monotonic() < end-1:
                                time.sleep(.15)
                                continue  # Native resize and reposition are separate events.
                            raise RuntimeError('mini: wrong dock position: '+dock)
                        im.save(path)
                        break
                if scene == 'mini' and path.is_file():
                    break
                time.sleep(.10)
            if scene != 'mini' and child.returncode != 0:
                raise RuntimeError(f'{scene}: child exited with {child.returncode}')
            if dpi != 144 or not path.is_file():
                raise RuntimeError(f'{scene}: no 144-DPI demo frame (observed DPI={dpi})')
        finally:
            if child.poll() is None:
                child.kill()  # Popen holds the process handle, not a process-name match.
            child.wait(timeout=5)

    with Image.open(path) as img:
        evidence = validate(img.convert('RGB'), scene)
        size = img.size
    final = path.rename(out / f'{scene}.png')
    print(f'PASS {final.name}: {size[0]}x{size[1]} dpi={dpi} {evidence} {dock}'.rstrip(), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--exe', type=Path, default=REPO/'target/release/Skynet-Firewall.exe')
    parser.add_argument('--out', type=Path, required=True, help='existing scratch directory outside repository')
    parser.add_argument('--scenes', nargs='+', choices=SCENES, default=SCENES)
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    root = args.out.resolve(strict=True)
    if not exe.is_file() or exe.suffix.lower() != '.exe':
        parser.error('--exe must be a trusted demo-capable GUI executable')
    if not root.is_dir() or root == Path(root.anchor) or root.is_relative_to(REPO):
        parser.error('--out must be an existing non-root directory outside the repository')
    if not ctypes.windll.user32.SetThreadDpiAwarenessContext(ctypes.c_void_p(-4)):
        raise OSError('cannot enable per-monitor DPI awareness')
    out = Path(tempfile.mkdtemp(prefix='fwmon-gui-', dir=root))
    print(f'EXE {exe}\nOUT {out}', flush=True)
    for scene in dict.fromkeys(args.scenes):
        capture(exe, out, scene)


if __name__ == '__main__':
    main()
