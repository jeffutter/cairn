import { defineSegment } from 'videowright';
import { card, desktop } from '../../components/stage';

let host: HTMLElement;

export default defineSegment({
  id: 'close',
  advances: [6],
  mount(el) {
    host = el;
  },
  async play(ctx) {
    card(desktop(host), 'One binary. <em>One SQLite file.</em>', 'No accounts, no cloud. Linux and macOS.', ['nix profile install github:jeffutter/cairn', 'github.com/jeffutter/cairn']);
    await ctx.hold(6000);
  },
});
