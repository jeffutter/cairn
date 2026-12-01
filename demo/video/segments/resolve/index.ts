import { shotScene } from '../../components/shots';

export default shotScene({
  id: 'resolve',
  capture: 'web-resolve',
  width: 1640,
  height: 758,
  frame: 'browser',
  shots: [
    { shot: 'replied', seconds: 5.0, address: 'cairn serve  ·  127.0.0.1',
      headline: { title: 'You decide <em>when it is done</em>', sub: 'Replies never resolve a thread. You do.' } },
    { shot: 'resolved', seconds: 3.0 },
  ],
});
