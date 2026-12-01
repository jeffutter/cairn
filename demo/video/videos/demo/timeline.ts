import '../../styles/signature/tokens.css';
import type { Timeline } from 'videowright';

const timeline: Timeline = {
  meta: { title: 'Cairn demo' },
  segments: [
    { id: 'title' },
    { id: 'claude', transition: 'fade' },
    { id: 'review', transition: 'fade' },
    { id: 'claude-reply', transition: 'fade' },
    { id: 'resolve', transition: 'fade' },
    { id: 'kinds', transition: 'fade' },
    { id: 'cli-split', transition: 'fade' },
    { id: 'cli-work', transition: 'fade' },
    { id: 'herdr', transition: 'fade' },
    { id: 'close', transition: 'fade' },
  ],
};
export default timeline;
