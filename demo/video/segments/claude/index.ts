import { captureScene } from '../../components/scene';

export default captureScene({
  id: 'claude',
  capture: 'claude',
  window: 'Claude Code',
  to: 'waiting',
  seconds: 15,
  headlines: [
    { at: 0, title: 'Ask your agent. <em>It already knows cairn.</em>', sub: 'Cairn writes the skill that teaches it' },
    { at: 7.5, title: 'It submits the work and <em>waits for you</em>', sub: 'You get a link to the page' },
  ],
});
