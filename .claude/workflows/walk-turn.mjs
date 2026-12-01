// Y-856: walk.sh sends one real Chat turn with this, so the walk shoots a thread and not the empty Chat.
//   node walk-turn.mjs <daemon url> <workspace> <prompt>   prints the thread's id as soon as the daemon names it
// It is Node's own WebSocket, so it needs no package. Exit 1 is a turn that did not complete.
const [base, workspace, text] = process.argv.slice(2)
const socket = new WebSocket(`${base.replace(/^http/, 'ws')}/api/workspaces/${encodeURIComponent(workspace)}/chat`)
const end = (why) => {
  if (why) console.error(`walk-turn: ${why}`)
  process.exit(why ? 1 : 0)
}
// A turn outlives its socket (ADR-0035), so a turn that the walk gives up on is cancelled first.
const stop = (why) => {
  socket.send(JSON.stringify({ type: 'cancel' }))
  setTimeout(() => end(why), 15_000)
}
socket.onopen = () => socket.send(JSON.stringify({ type: 'turn', text, harness: 'claude', mode: 'supervised' }))
socket.onmessage = ({ data }) => {
  const frame = JSON.parse(data)
  if (frame.type === 'thread.started') console.log(frame.payload.thread)
  if (frame.type === 'error') end(`${frame.kind}: ${frame.said}`)
  // Nobody is there to answer, and the walk approves nothing on a real machine.
  if (frame.type === 'request.opened') stop('the turn asked for an approval')
  if (frame.type === 'turn.completed') end(frame.payload.state === 'completed' ? '' : `the turn ended as ${frame.payload.state}`)
}
socket.onclose = () => end('the socket closed before the turn ended')
setTimeout(() => stop('the turn did not end in 240 s'), 240_000)
