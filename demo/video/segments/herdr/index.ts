// The Herdr scene: screenshots of the real app (herdr/capture.py) with a drawn pointer. The click
// points are read off the screenshots.
import { shotScene } from '../../components/shots';

export default shotScene({
  id: 'herdr',
  capture: 'herdr',
  width: 1640,
  height: 810,
  frame: 'app',
  shots: [
    { shot: 'terminal', seconds: 3.0, click: [1589, 24], // the Cairn button
      headline: { title: 'Built into <em>Herdr</em>', sub: 'A review panel beside your terminals and agents' } },
    { shot: 'panel', seconds: 2.6 },
    { shot: 'opened', seconds: 4.0, click: [1600, 390], // + beside Rollout
      headline: { title: 'It opens <em>when your agent submits</em>', sub: 'Or revises: no browser tab to find' } },
    { shot: 'composer', seconds: 1.4 },
    { shot: 'typed', seconds: 2.8, click: [1576, 728], // Send
      headline: { title: 'Comment <em>without leaving the terminal</em>', sub: 'On a section, or on the whole revision' } },
    { shot: 'posted', seconds: 2.8 },
    { shot: 'revised', seconds: 4.2, click: [1510, 672], // Resolve
      headline: { title: 'Replies <em>arrive in the panel</em>', sub: 'Read the new revision, then resolve' } },
    { shot: 'resolved', seconds: 3.2 },
  ],
});
