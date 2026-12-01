// A scene that plays one terminal capture, or a stretch of it, under headlines that change at set
// times.
import { defineSegment, type Segment } from 'videowright';
import { type Capture, desktop, headline, loadCapture, play, terminal } from './stage';

export interface Headline {
  /** Seconds into the scene, or the name of a mark in the capture. */
  at: number | string;
  title: string;
  sub: string;
}

export function captureScene(spec: {
  id: string;
  capture: string;
  window: string;
  seconds: number;
  /** The capture mark the scene starts at; the beginning when absent. */
  from?: string;
  /** The capture mark the scene stops at; it holds that frame for the rest of its time. */
  to?: string;
  headlines: Headline[];
}): Segment {
  let capture: Capture;
  let host: HTMLElement;
  return defineSegment({
    id: spec.id,
    advances: [spec.seconds],
    async mount(el) {
      capture = await loadCapture(spec.capture);
      host = el;
    },
    async play(ctx) {
      const mark = (name: string) => {
        const seconds = capture.marks[name];
        if (seconds === undefined) throw new Error(`capture "${spec.capture}" has no mark "${name}"`);
        return seconds;
      };
      const start = spec.from === undefined ? 0 : mark(spec.from);
      const end = spec.to === undefined ? Infinity : mark(spec.to);
      const times = spec.headlines.map(({ at }) => (typeof at === 'number' ? at : mark(at) - start));
      const stage = desktop(host);
      const term = terminal(stage, capture, { y: 262, title: spec.window, delay: 150 });
      let next = 0;
      await play(ctx, spec.seconds, (t) => {
        while (next < spec.headlines.length && times[next] <= t) {
          headline(stage, spec.headlines[next].title, spec.headlines[next].sub);
          next++;
        }
        term.show(Math.min(start + t, end - 0.01));
      });
    },
  });
}
