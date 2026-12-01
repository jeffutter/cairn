import { captureScene } from '../../components/scene';

export default captureScene({
  id: 'claude-reply',
  capture: 'claude',
  window: 'Claude Code',
  from: 'waiting',
  seconds: 10,
  headlines: [
    { at: 0, title: 'Your agent <em>reads and revises</em>', sub: 'Every edit is a new revision, with a reply in each thread' },
  ],
});
