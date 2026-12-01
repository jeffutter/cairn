import { shotScene } from '../../components/shots';

export default shotScene({
  id: 'kinds',
  capture: 'web-kinds',
  width: 1640,
  height: 758,
  frame: 'browser',
  shots: [
    { shot: 'list', seconds: 3.4, address: 'cairn serve  ·  every artifact',
      headline: { title: 'More than <em>markdown</em>', sub: 'Documents, diagrams, images, HTML and audio' } },
    { shot: 'diagram', seconds: 2.6, address: 'Mermaid and SVG diagrams' },
    { shot: 'image', seconds: 2.4, address: 'Images' },
    { shot: 'html', seconds: 3.0, address: 'HTML pages, sandboxed' },
    { shot: 'markdown', seconds: 3.2, address: 'Audio, embedded in a document' },
  ],
});
