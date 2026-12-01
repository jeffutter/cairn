// A scene made of screenshots of a real window, with a drawn pointer that moves to each clicked
// control before the next screenshot appears.
import { defineSegment, type Segment } from 'videowright';
import { desktop, headline, play } from './stage';

export interface Shot {
  /** File name in the capture, without `.png`. */
  shot: string;
  seconds: number;
  /** Where the pointer clicks to reach the next shot, in window units. Defaults to the capture's
   *  clicks.json. */
  click?: [number, number];
  /** Replaces the headline when this shot appears. */
  headline?: { title: string; sub: string };
  /** Text in the window's address bar from this shot on. */
  address?: string;
}

const MOVE = 0.9; // seconds the pointer travels before a click
const BAR = 52; // height of the drawn browser bar
const files = import.meta.glob<string>('../captures/*/*.png', { eager: true, query: '?url', import: 'default' });
const clickFiles = import.meta.glob<Record<string, [number, number]>>('../captures/*/clicks.json', { eager: true, import: 'default' });

export function shotScene(spec: {
  id: string;
  capture: string;
  /** The size the screenshots are shown at; click points are in these units. */
  width: number;
  height: number;
  /** `browser` draws an address bar above the shot; `app` draws window buttons over it. */
  frame: 'browser' | 'app';
  shots: Shot[];
}): Segment {
  const { width: W, height: H, shots } = spec;
  const seconds = shots.reduce((sum, s) => sum + s.seconds, 0);
  const bar = spec.frame === 'browser' ? BAR : 0;
  let images: HTMLImageElement[];
  let host: HTMLElement;
  return defineSegment({
    id: spec.id,
    advances: [seconds],
    async mount(el) {
      images = await Promise.all(shots.map(async ({ shot }) => {
        const url = files[`../captures/${spec.capture}/${shot}.png`];
        if (!url) throw new Error(`no screenshot "${spec.capture}/${shot}": run demo/video/capture.sh`);
        const image = new Image();
        image.src = url;
        await image.decode();
        return image;
      }));
      host = el;
    },
    async play(ctx) {
      const clicks = shots.map((s) => s.click ?? clickFiles[`../captures/${spec.capture}/clicks.json`]?.[s.shot]);
      const stage = desktop(host);
      const dots = ['#f7768e', '#e3b341', '#57b98a'].map((c, i) =>
        `<i style="position:absolute;left:${18 + i * 24}px;top:${bar ? 19 : 20}px;width:14px;height:14px;border-radius:50%;background:${c}"></i>`).join('');
      const window = document.createElement('div');
      window.style.cssText = `position:absolute;left:${(1920 - W) / 2}px;top:245px;width:${W}px;height:${H + bar}px`;
      window.innerHTML = `
        <div style="position:absolute;inset:0;border-radius:16px;overflow:hidden;background:var(--color-surface);box-shadow:0 0 0 1px var(--color-border),0 30px 80px #0009">
          ${bar ? `<div data-address style="position:absolute;left:50%;top:9px;width:620px;margin-left:-310px;height:34px;border-radius:9px;background:var(--color-terminal);text-align:center;font:500 22px/34px var(--font-body);color:var(--color-muted)"></div>` : ''}
          <canvas width="${images[0].naturalWidth}" height="${images[0].naturalHeight}" style="position:absolute;left:0;top:${bar}px;width:${W}px;height:${H}px"></canvas>
          ${dots}
        </div>
        <div style="position:absolute;left:0;top:${bar}px">
          <div data-ring style="position:absolute;width:56px;height:56px;margin:-28px;border-radius:50%;border:4px solid var(--color-accent);opacity:0"></div>
          <svg data-pointer width="40" height="40" viewBox="0 0 24 24" style="position:absolute;margin:-3px;filter:drop-shadow(0 3px 5px #000a)">
            <path d="M3 2l7 19 2.6-7.4L20 11z" fill="#fff" stroke="#0f1826" stroke-width="1.4" stroke-linejoin="round"/>
          </svg>
        </div>`;
      stage.append(window);
      window.animate([{ opacity: 0, transform: 'scale(0.97)' }, { opacity: 1, transform: 'scale(1)' }],
        { duration: 600, delay: 150, easing: 'ease-out', fill: 'both' });
      const draw = (window.querySelector('canvas') as HTMLCanvasElement).getContext('2d') as CanvasRenderingContext2D;
      const pointer = window.querySelector('[data-pointer]') as SVGElement;
      const ring = window.querySelector('[data-ring]') as HTMLElement;
      const address = window.querySelector('[data-address]');

      // Where the pointer is when shot `i` appears: its last click, or its starting rest.
      const rest = (i: number): [number, number] => {
        for (let k = i - 1; k >= 0; k--) {
          const click = clicks[k];
          if (click) return click;
        }
        return [W * 0.62, H * 0.7];
      };

      let shown = -1;
      await play(ctx, seconds, (t) => {
        let i = 0, start = 0;
        while (i + 1 < shots.length && t >= start + shots[i].seconds) start += shots[i++].seconds;
        while (shown < i) {
          const s = shots[++shown];
          if (s.headline) headline(stage, s.headline.title, s.headline.sub);
          if (address && s.address) address.textContent = s.address;
        }
        const since = t - start;
        // Crossfade from the previous screenshot.
        const fade = i === 0 ? 1 : Math.min(1, since / 0.18);
        draw.globalAlpha = 1;
        if (fade < 1) draw.drawImage(images[i - 1], 0, 0);
        draw.globalAlpha = fade;
        draw.drawImage(images[i], 0, 0);

        // The pointer rests where it last clicked, then eases to the next control.
        const from = rest(i);
        const click = clicks[i];
        const to = click ?? from;
        const arrive = shots[i].seconds - 0.25;
        const p = Math.min(1, Math.max(0, (since - (arrive - MOVE)) / MOVE));
        const e = p < 0.5 ? 4 * p ** 3 : 1 - (-2 * p + 2) ** 3 / 2;
        pointer.style.left = `${from[0] + (to[0] - from[0]) * e}px`;
        pointer.style.top = `${from[1] + (to[1] - from[1]) * e}px`;

        // A ring at the click, spanning the change of screenshot.
        const before = i > 0 ? clicks[i - 1] : undefined;
        const pulse = before && since < 0.25 ? { at: before, age: since + 0.25 }
          : click && since >= arrive ? { at: click, age: since - arrive } : null;
        ring.style.opacity = pulse ? String(1 - pulse.age / 0.5) : '0';
        if (pulse) {
          ring.style.left = `${pulse.at[0]}px`;
          ring.style.top = `${pulse.at[1]}px`;
          ring.style.transform = `scale(${0.35 + pulse.age * 1.5})`;
        }
      });
    },
  });
}
