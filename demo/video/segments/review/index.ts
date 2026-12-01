import { shotScene } from '../../components/shots';

export default shotScene({
  id: 'review',
  capture: 'web-review',
  width: 1640,
  height: 758,
  frame: 'browser',
  shots: [
    { shot: 'page', seconds: 4.2, address: 'cairn serve  ·  127.0.0.1',
      headline: { title: 'Read it <em>in your browser</em>', sub: 'Markdown and diagrams, rendered on your machine' } },
    { shot: 'rollout', seconds: 2.4, headline: { title: 'Comment on <em>the exact line</em>', sub: 'Click a line number' } },
    { shot: 'line-typed', seconds: 3.0 },
    { shot: 'line-posted', seconds: 2.4, headline: { title: 'Or on <em>a whole section</em>', sub: 'Each comment starts a thread' } },
    { shot: 'section-typed', seconds: 3.0 },
    { shot: 'section-posted', seconds: 3.0 },
  ],
});
