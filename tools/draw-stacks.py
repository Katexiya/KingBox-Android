"""Bake the decorative music covers from KingBox's SVG scenes and icons.

Run after draw-scenes.mjs or changing either glyph. Playwright, Chrome and
FFmpeg are development tools only. The app needs no rasterisation dependency.
"""
from pathlib import Path
import argparse
import subprocess

from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1] / "app/src/main/assets/web"
OUTPUT = WEB / "thumbs"
SCALE = 4
STYLE = """
html, body {background:transparent!important;opacity:1!important}
body > :not(#samples,.symbols), body::after {display:none!important}
#samples {position:absolute;top:0;left:0;width:224px;height:96px;display:flex}
#samples span {position:relative;margin:24px 23px;width:66px;height:48px}
#samples b {
  position:absolute;top:0;left:9px;width:48px;height:48px;display:grid;place-items:center;
  border-radius:11px;box-shadow:0 4px 9px rgba(27,48,71,.17),inset 0 0 0 1.5px rgba(255,255,255,.9);
  background:var(--history-art) 85% 40%/cover;transform:translate(-10px,2px) rotate(-15deg)
}
#samples b:nth-child(2){transform:translate(10px,1px) rotate(14deg);background-image:var(--video-art)}
#samples b:last-child{transform:translateY(-2px);background-image:linear-gradient(#321d4444,#321d4466),var(--music-art)}
#samples span+span b:first-child{background-image:var(--music-art)}
#samples span+span b:nth-child(2){background-image:var(--tasks-art)}
#samples span+span b:last-child{background-image:linear-gradient(#0e345733,#0e345788),var(--video-art)}
#samples .ico{color:white;fill:white;stroke-width:1.2}
#samples span+span .ico{stroke-width:2;fill:none}
"""


def render(page, theme, night):
    name = theme + ("-night" if night else "")
    expected = [f'art/{name}-{part}.svg' for part in ("video", "music", "history", "tasks")]
    page.evaluate("""async ([theme, night, urls])=>{
        const root = document.documentElement;
        root.dataset.art = theme;
        root.dataset.night = String(night);
        const styles = getComputedStyle(root);
        for (const glyph of ['i-heart','i-music'])
            if (!document.getElementById(glyph)) throw new Error(glyph);
        await Promise.all(urls.map(async url=>{
            const token = '--'+url.split('-').pop().slice(0,-4)+'-art';
            if (!styles.getPropertyValue(token).includes(url)) throw new Error(token);
            const im = new Image(); im.src = url; await im.decode();
        }));
    }""", [theme, int(night), expected])
    png = page.locator('#samples').screenshot(omit_background=True, animations='disabled')
    return subprocess.run(['ffmpeg', '-loglevel', 'error', '-i', 'pipe:0', '-frames:v', '1',
                           '-c:v', 'libwebp', '-lossless', '1', '-compression_level', '6',
                           '-f', 'webp', 'pipe:1'], input=png, stdout=subprocess.PIPE, check=True).stdout


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--chrome', default=r'C:\Program Files\Google\Chrome\Application\chrome.exe')
    cli.add_argument('--check', action='store_true')
    args = cli.parse_args()
    if not args.check:
        OUTPUT.mkdir(exist_ok=True)
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.chrome, headless=True,
            args=['--disable-background-networking', '--force-color-profile=srgb', '--disable-gpu',
                  '--allow-file-access-from-files'])
        page = browser.new_page(viewport={'width': 640, 'height': 840}, device_scale_factor=SCALE)
        page.set_default_timeout(6000)
        def local(route):
            url = route.request.url
            if url == (WEB / 'app.js').as_uri():
                route.fulfill(status=200, content_type='application/javascript', body='')
            elif url.startswith(WEB.as_uri() + '/') or url.startswith('data:'):
                route.continue_()
            else:
                route.abort()
        page.route('**/*', local)
        page.goto((WEB / 'index.html').as_uri())
        page.add_style_tag(content=STYLE)
        page.evaluate("""()=>{
            const art = document.createElement('div');
            art.id = 'samples';
            for (const icon of ['heart','music'])
                art.insertAdjacentHTML('beforeend', '<span><b></b><b></b><b><svg class="ico">'
                    + '<use href="#i-'+icon+'"/></svg></b></span>');
            document.body.append(art);
        }""")
        for theme in ('shore','press','silk'):
            for night in (False, True):
                output = OUTPUT / (theme + ('-night' if night else '') + '.webp')
                data = render(page, theme, night)
                if args.check:
                    if output.read_bytes() != data:
                        raise RuntimeError(f'Stale cover sheet {output.name}')
                else:
                    output.write_bytes(data)
                print(output.name, len(data), 'verified' if args.check else 'drawn')
        browser.close()


if __name__ == "__main__":
    main()
