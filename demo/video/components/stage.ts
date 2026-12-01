// The shared frame of every capture scene: desktop background, headline, terminal windows,
// and frame-exact playback of a captured terminal.
import type { PlayerContext } from 'videowright';
import mark from '../styles/signature/cairn.svg?raw';

export interface Capture {
  /** Seconds at which each distinct frame first appears, ascending. */
  times: number[];
  images: HTMLImageElement[];
  /** Moments the capture script named, in seconds. */
  marks: Record<string, number>;
}

const manifests = import.meta.glob<{ frames: { t: number; file: string }[]; marks?: Record<string, number> }>('../captures/*/manifest.json', { eager: true, import: 'default' });
const files = import.meta.glob<string>('../captures/*/*.png', { eager: true, query: '?url', import: 'default' });

export async function loadCapture(name: string): Promise<Capture> {
  const manifest = manifests[`../captures/${name}/manifest.json`];
  if (!manifest) throw new Error(`no capture "${name}": run demo/video/capture.sh`);
  const images = await Promise.all(manifest.frames.map(async (f) => {
    const image = new Image();
    image.src = files[`../captures/${name}/${f.file}`];
    await image.decode();
    return image;
  }));
  return { times: manifest.frames.map((f) => f.t), images, marks: manifest.marks ?? {} };
}

export function desktop(el: HTMLElement): HTMLElement {
  el.innerHTML = `<div style="position:absolute;inset:0;overflow:hidden;color:var(--color-fg);font-family:var(--font-body);
    background:
      radial-gradient(1100px 700px at 8% -10%, #e3b34126, transparent 70%),
      radial-gradient(1200px 800px at 105% 110%, #2ac3de24, transparent 70%),
      var(--color-bg);"></div>`;
  return el.firstElementChild as HTMLElement;
}

function rise(node: HTMLElement, delay = 0): void {
  node.animate([{ opacity: 0, transform: 'translateY(24px)' }, { opacity: 1, transform: 'translateY(0)' }],
    { duration: 500, delay, easing: 'ease-out', fill: 'both' });
}

/** Replaces the headline. `title` may mark its key phrase with <em>. */
export function headline(stage: HTMLElement, title: string, sub: string): void {
  stage.querySelector('[data-headline]')?.remove();
  const box = document.createElement('div');
  box.dataset.headline = '';
  box.style.cssText = 'position:absolute;left:0;right:0;top:46px;text-align:center';
  box.innerHTML = `
    <div style="font:750 80px/1.1 var(--font-display);letter-spacing:-0.02em">${title.replaceAll('<em>', '<em style="font-style:normal;color:var(--color-accent)">')}</div>
    <div style="font:450 38px/1.3 var(--font-body);color:var(--color-muted);margin-top:14px">${sub}</div>`;
  stage.append(box);
  rise(box.children[0] as HTMLElement);
  rise(box.children[1] as HTMLElement, 120);
}

export interface Terminal {
  node: HTMLElement;
  /** Draws the capture's frame for `seconds`. */
  show(seconds: number): void;
}

/** A terminal window around a capture. Frames are recorded at twice the size shown, so they are drawn at half. */
export function terminal(stage: HTMLElement, capture: Capture, opts: { x?: number; y: number; title: string; delay?: number }): Terminal {
  const { naturalWidth, naturalHeight } = capture.images[0];
  const w = naturalWidth / 2, h = naturalHeight / 2, pad = 14;
  const x = opts.x ?? (1920 - w - 2 * pad) / 2;
  const node = document.createElement('div');
  node.style.cssText = `position:absolute;left:${x}px;top:${opts.y}px;width:${w + 2 * pad}px;border-radius:16px;overflow:hidden;
    background:var(--color-terminal);box-shadow:0 0 0 1px var(--color-border),0 30px 80px #0009`;
  node.innerHTML = `
    <div style="height:52px;display:flex;align-items:center;gap:11px;padding:0 20px;background:var(--color-surface);border-bottom:1px solid var(--color-border)">
      <i style="width:15px;height:15px;border-radius:50%;background:#f7768e"></i>
      <i style="width:15px;height:15px;border-radius:50%;background:#e3b341"></i>
      <i style="width:15px;height:15px;border-radius:50%;background:#57b98a"></i>
      <span style="flex:1;text-align:center;margin-right:70px;font:600 24px var(--font-body);color:var(--color-muted)">${opts.title}</span>
    </div>
    <canvas width="${naturalWidth}" height="${naturalHeight}" style="display:block;margin:${pad}px;width:${w}px;height:${h}px"></canvas>`;
  stage.append(node);
  node.animate([{ opacity: 0, transform: 'scale(0.97)' }, { opacity: 1, transform: 'scale(1)' }],
    { duration: 600, delay: opts.delay ?? 0, easing: 'ease-out', fill: 'both' });
  const draw = (node.querySelector('canvas') as HTMLCanvasElement).getContext('2d') as CanvasRenderingContext2D;
  let shown = -1;
  const show = (seconds: number) => {
    let i = 0;
    while (i + 1 < capture.times.length && capture.times[i + 1] <= seconds) i++;
    if (i !== shown) draw.drawImage(capture.images[(shown = i)], 0, 0);
  };
  show(0);
  return { node, show };
}

/** A centred title card: the cairn mark, a headline, a line under it and optional code lines. */
export function card(stage: HTMLElement, title: string, sub: string, code: string[] = []): void {
  const box = document.createElement('div');
  box.style.cssText = 'position:absolute;inset:0;display:flex;flex-direction:column;align-items:center;justify-content:center;text-align:center';
  box.innerHTML = `
    <div style="color:var(--color-accent)">${mark.replace('<svg ', '<svg width="190" height="190" ')}</div>
    <div style="font:780 112px/1.1 var(--font-display);letter-spacing:-0.025em;margin-top:36px;max-width:1700px">${title.replaceAll('<em>', '<em style="font-style:normal;color:var(--color-accent)">')}</div>
    <div style="font:450 46px/1.35 var(--font-body);color:var(--color-muted);margin-top:26px">${sub}</div>
    ${code.map((c) => `<div style="font:400 38px var(--font-mono);color:var(--color-accent-2);background:var(--color-surface);border:1px solid var(--color-border);border-radius:14px;padding:20px 34px;margin-top:34px">${c}</div>`).join('')}`;
  stage.append(box);
  [...box.children].forEach((child, i) => rise(child as HTMLElement, i * 140));
}

/** Calls `tick` with the elapsed seconds on every frame until `seconds` have passed. */
export async function play(ctx: PlayerContext, seconds: number, tick: (t: number) => void): Promise<void> {
  const start = ctx.clock();
  const loop = () => {
    if (ctx.signal.aborted) return;
    tick((ctx.clock() - start) / 1000);
    requestAnimationFrame(loop);
  };
  loop();
  await ctx.hold(seconds * 1000);
}
