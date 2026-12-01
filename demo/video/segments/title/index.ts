import { defineSegment } from 'videowright';
import { card, desktop } from '../../components/stage';

let host: HTMLElement;

export default defineSegment({
  id: 'title',
  advances: [5],
  mount(el) {
    host = el;
  },
  async play(ctx) {
    card(desktop(host), '<em>Cairn</em>', 'Review what your coding agent writes', []);
    await ctx.hold(5000);
  },
});
