// The private plugin bundle prepends relayArgv for this AccordCode session.
const paneId = 'accordcode-connections'
const commandName = 'accord-connections'
const councilPaneId = 'accordcode-council'
const councilCommand = 'accord-council'
const protocols = [
  ['anthropic_messages', 'Anthropic Messages'],
  ['open_ai_chat_completions', 'OpenAI Chat Completions'],
  ['open_ai_responses', 'OpenAI Responses'],
]
const profiles = [
  ['default', 'Default'],
  ['claude_code', 'Claude Code'],
  ['codex', 'Codex'],
  ['open_code', 'OpenCode'],
]

async function request($, action) {
  const { token } = await $.process.open({ argv: relayArgv })
  try {
    await $.process.send({ token, text: JSON.stringify(action) + '\n' })
    let stdout = ''
    while (!stdout.includes('\n')) {
      const part = await $.process.read({ token, as: 'text' })
      if ('exit' in part) break
      if (part.stream === 'stdout') stdout += part.text
    }
    return JSON.parse(stdout)
  } finally {
    await $.process.close({ token }).catch(() => {})
  }
}

let connectionRows = []
let activeId = null
let selectedId = null
let draft = null
let deleting = false
let connectionBusy = false
let connectionNotice = ''

const redraw = ($) => $.ui.invalidate('ui.render')

async function invokeConnections($, action) {
  if (connectionBusy) return
  connectionBusy = true
  connectionNotice = ''
  redraw($)
  try {
    const reply = await request($, action)
    connectionNotice = reply.message
    if (reply.ok) {
      connectionRows = reply.connections
      activeId = reply.active_id
      if (!connectionRows.some(({ id }) => id === selectedId)) selectedId = null
      draft = null
      deleting = false
    }
  } catch {
    connectionNotice = 'The AccordCode session could not be reached.'
  } finally {
    connectionBusy = false
    redraw($)
  }
}

function renderConnections($, e) {
  const { Box, Text, Input, Button } = $.ui.resolve(e)
  const label = (text) => Text({ children: [String(text).replace(/[\x00-\x1f\x7f-\x9f]/g, ' ')] })
  const button = (key, text, action) => Button({ key, label: text, onPress: action })
  const row = (children) => Box({ flexDirection: 'row', columnGap: 2, children })
  const column = (children) => Box({ flexDirection: 'column', children })
  const local = (action) => () => { action(); redraw($) }
  const selected = connectionRows.find(({ id }) => id === selectedId)
  const apiAction = (op, options = {}) => () => invokeConnections($, { op, id: selectedId, ...options })
  const status = connectionBusy ? 'Working…' : connectionNotice
  const children = status ? [label(status)] : []
  if (connectionBusy) return column(children)

  if (draft) {
    const field = (key, title, rows = 1) => Input({
      key, label: title, value: draft[key], rows,
      onInput: (value) => { if (draft) draft[key] = value },
      onSubmit: (value) => { if (draft) draft[key] = value },
    })
    const choices = (key, values) => row(values.map(([value, name]) =>
      button(value, value === draft[key] ? '[' + name + ']' : name,
        local(() => { draft[key] = value }))))
    return column([
      ...children,
      field('name', 'Name'),
      field('base_url', 'API base URL'),
      choices('protocol', protocols),
      choices('client_profile', profiles),
      field('models', 'Model IDs, one per line', 3),
      row([
        button('save', 'Save', () => {
          const { name, base_url, protocol, client_profile, models } = draft
          return apiAction('edit', {
            name, base_url, protocol, client_profile,
            model_ids: models.split('\n').map((model) => model.trim()),
          })()
        }),
        button('cancel', 'Cancel', local(() => { draft = null })),
      ]),
    ])
  }

  if (selected) {
    const profileName = profiles.find(([value]) => value === selected.client_profile)?.[1]
    const protocolName = protocols.find(([value]) => value === selected.protocol)?.[1]
    children.push(
      label(selected.name + ' · ' + (profileName ?? selected.client_profile)),
      label(selected.base_url + ' · ' + (protocolName ?? selected.protocol)),
    )
    if (deleting) {
      children.push(label('Delete this connection?'))
      children.push(row([
        button('confirm', 'Delete', apiAction('delete')),
        button('cancel', 'Cancel', local(() => { deleting = false })),
      ]))
    } else {
      children.push(row([
        button('back', 'Back', local(() => { selectedId = null })),
        button('edit', 'Edit', local(() => {
          draft = { ...selected, models: selected.model_ids.join('\n') }
        })),
        button('activate', 'Use at next launch', apiAction('activate')),
        button('check', 'Check connection', apiAction('check')),
        button('delete', 'Delete', local(() => { deleting = true })),
      ]))
      children.push(label('Models for next launch (first is the default):'))
      for (const [index, model] of selected.model_ids.entries()) {
        children.push(button('model-' + index, model, apiAction('model', { model_id: model })))
      }
    }
    return column(children)
  }

  for (const connection of connectionRows) {
    const suffix = connection.id === activeId ? ' · active' : ''
    const name = connection.name + ' · ' + connection.id + suffix
    children.push(button(connection.id, name, local(() => { selectedId = connection.id })))
  }
  children.push(label('Exit Claude, then run accordcode connections <storage> add or rekey <id>.'))
  children.push(button('refresh', 'Refresh', () => invokeConnections($, { op: 'list' })))
  return column(children)
}

let connections = []
let participants = [null, null]
let leader = 0
let rounds = 1
let task = ''
let choosing = null
let council = null
let transcript = null
let discussionId = ''
let savedIds = []
let retryHandoff = false
let setup = false
let busy = false
let notice = ''

async function invoke($, action) {
  if (busy) return
  busy = true
  notice = ''
  redraw($)
  try {
    const reply = await request($, action)
    notice = reply.message
    if (!reply.ok) return
    if (reply.discussion_ids) savedIds = reply.discussion_ids
    if (action.op === 'list') {
      connections = reply.connections
    } else {
      council = reply.council
      transcript = action.op === 'council_transcript' ? reply.transcript : null
      if (['council_start', 'council_restore'].includes(action.op)) setup = false
      retryHandoff = false
    }
  } catch {
    notice = 'The AccordCode council could not be reached.'
  } finally {
    busy = false
    redraw($)
  }
}

async function handoff($, retryUncertain) {
  if (busy) return
  const { id, task, summary } = council
  busy = true
  retryHandoff = false
  notice = ''
  redraw($)
  let begun = false
  try {
    const start = await request($, {
      op: 'council_handoff_begin', discussion_id: id, retry_uncertain: retryUncertain,
    })
    if (!start.ok) {
      notice = start.message
      return
    }
    begun = true
    council = start.council
    const handoffId = start.handoff_id
    if (typeof handoffId !== 'string' || handoffId.length === 0) {
      throw new Error('Missing handoff ID')
    }
    await $.prompt.fill({
      mode: 'append',
      text: `\n\nOriginal task:\n${task}\n\nCouncil summary:\n${summary}\n\nCouncil discussion ID: ${id}\nHandoff ID: ${handoffId}\n`,
    })
    const confirmed = await request($, {
      op: 'council_handoff_confirm', discussion_id: id, handoff_id: handoffId,
    })
    if (!confirmed.ok) throw new Error('Handoff confirmation failed')
    council = confirmed.council
    notice = 'Draft added. Close this pane, review the draft, and press Enter in Claude to send it.'
  } catch {
    notice = begun
      ? 'Draft insertion is uncertain. Check the Claude prompt before choosing to retry.'
      : 'Could not verify the handoff start. Refresh its status before trying again.'
  } finally {
    busy = false
    redraw($)
  }
}

function renderCouncil($, e) {
  const { Box, Button, Input, Text } = $.ui.resolve(e)
  const text = (value) => Text({
    children: [String(value ?? '').replace(/[\x00-\x09\x0b-\x1f\x7f-\x9f]/g, ' ')],
  })
  const button = (key, label, onPress) => Button({ key, label, onPress })
  const column = (children) => Box({ flexDirection: 'column', children })
  const local = (action) => () => { action(); redraw($) }
  const rpc = (op) => () => invoke($, { op })
  const controls = []
  if (notice) controls.push(text(notice))
  if (busy) return column([...controls, text('Working…')])

  if (transcript !== null) {
    const body = typeof transcript === 'string' ? transcript : JSON.stringify(transcript, null, 2)
    return column([
      ...controls,
      button('back', 'Back to Council', local(() => { transcript = null })),
      text(body),
    ])
  }

  const transcriptControls = () => [
    Input({
      key: 'discussion-id', label: 'Discussion ID (optional)', value: discussionId,
      onInput: (value) => { discussionId = value },
      onSubmit: (value) => { discussionId = value },
    }),
    button('transcript', 'Load full transcript', () => invoke($, {
      op: 'council_transcript',
      ...(discussionId.trim() ? { discussion_id: discussionId.trim() } : {}),
    })),
  ]

  const restoreControls = () => [
    ...(savedIds.length > 0 ? [text('Recent saved discussions'), ...savedIds.slice(0, 5)
      .map((savedId) => button('restore-' + savedId, savedId,
        () => invoke($, { op: 'council_restore', discussion_id: savedId })))] : []),
    Input({
      key: 'restore-id', label: 'Saved discussion ID', value: discussionId,
      onInput: (value) => { discussionId = value },
      onSubmit: (value) => { discussionId = value },
    }),
    button('restore', 'Restore discussion', () => {
      if (discussionId.trim()) return invoke($, { op: 'council_restore', discussion_id: discussionId.trim() })
      notice = 'Enter a saved discussion ID.'
      redraw($)
    }),
  ]

  if (council && !setup) {
    const phase = council.phase ? ` · ${council.phase}` : ''
    controls.push(text(`Council ${council.id} · ${council.status} · round ${council.round ?? 0}${phase}`))
    if (council.error) controls.push(text(council.error))
    const running = ['running', 'stopping'].includes(council.status)
    controls.push(button('refresh', 'Refresh progress', rpc('council_status')))
    if (council.status === 'running') controls.push(button('stop', 'Stop', rpc('council_stop')))
    if (['stopped', 'cancelled', 'paused', 'failed'].includes(council.status)) {
      controls.push(button('resume', 'Resume', rpc('council_resume')))
      controls.push(button('replace-models', 'Start new discussion with replacement models', local(() => {
        task = council.task
        participants = council.participants.map(({ model }) => connections.some((connection) =>
          connection.id === model.connection_id && connection.model_ids.includes(model.model_id))
          ? model : null)
        leader = 0
        choosing = null
        setup = true
      })))
    }
    if (!running) controls.push(button('new', 'New discussion', local(() => { setup = true })))
    controls.push(...transcriptControls())
    if (!running) controls.push(...restoreControls())
    if (council.status === 'completed' && council.summary) {
      if (council.handoff === 'confirmed') {
        controls.push(text('Draft insertion confirmed. Review the Claude prompt before sending.'))
      } else if (council.handoff === 'started') {
        controls.push(text('Draft insertion is uncertain. Check the Claude prompt for duplicate text.'))
        if (retryHandoff) {
          controls.push(button('execute-retry-confirm', 'I checked the prompt. Insert draft again',
            () => handoff($, true)))
          controls.push(button('execute-retry-cancel', 'Cancel retry', local(() => { retryHandoff = false })))
        } else {
          controls.push(button('execute-retry', 'Retry uncertain handoff', local(() => { retryHandoff = true })))
        }
      } else {
        controls.push(button('execute', 'Pass to execution', () => handoff($, false)))
      }
    }
    for (const participant of council.participants ?? []) {
      const model = participant.model?.model_id ?? participant.model ?? 'Participant'
      controls.push(text(`${model} · ${participant.status}`))
      if (participant.text) controls.push(text(participant.text.slice(-1200)))
      if (participant.error) controls.push(text(participant.error))
    }
    if (council.summary) controls.push(text(council.summary))
    return column(controls)
  }

  if (choosing !== null) {
    controls.push(button('cancel-model', 'Back', local(() => { choosing = null })))
    for (const connection of connections) {
      for (const [index, model] of connection.model_ids.entries()) {
        controls.push(button(`${connection.id}-${index}`, `${connection.name} · ${model}`, local(() => {
          participants[choosing] = { connection_id: connection.id, model_id: model }
          choosing = null
        })))
      }
    }
    if (!connections.length) controls.push(text('Add a connection before starting Council.'))
    return column(controls)
  }

  if (council) controls.push(button('back', 'Return to discussion', local(() => { setup = false })))
  controls.push(Input({
    key: 'task', label: 'Task for Council', value: task, rows: 4,
    onInput: (value) => { task = value },
    onSubmit: (value) => { task = value; redraw($) },
  }))
  for (const [index, participant] of participants.entries()) {
    const connection = connections.find(({ id }) => id === participant?.connection_id)
    const model = connection ? `${connection.name} · ${participant.model_id}` : 'Choose model'
    controls.push(button('participant-' + index, `${index + 1}. ${model}`, local(() => { choosing = index })))
    controls.push(button('leader-' + index, leader === index ? 'Leader selected' : 'Set as leader',
      local(() => { leader = index })))
  }
  if (participants.length < 4) {
    controls.push(button('add', 'Add participant', local(() => { participants.push(null) })))
  }
  if (participants.length > 2) {
    controls.push(button('remove', 'Remove last participant', local(() => {
      participants.pop()
      if (leader >= participants.length) leader = 0
    })))
  }
  controls.push(button('rounds', `Rounds: ${rounds}`, local(() => { rounds = rounds === 1 ? 2 : 1 })))
  controls.push(...restoreControls())
  controls.push(button('start', 'Start Council', () => {
    if (!task.trim() || participants.some((participant) => !participant)) {
      notice = 'Enter a task and choose a model for each participant.'
      redraw($)
      return
    }
    return invoke($, { op: 'council_start', task: task.trim(), participants, leader, rounds })
  }))
  return column(controls)
}

export function register(on) {
  on('session.start', async ($, e, next) => {
    await $.command.register({ name: commandName, description: 'Manage AccordCode API connections' })
    await $.command.register({ name: councilCommand, description: 'Open AccordCode Council' })
    return next(e)
  })

  on('command.run', { command: commandName }, async ($) => {
    await $.ui.open({ id: paneId, title: 'AccordCode connections', focus: true, closeOnEscape: true })
    await invokeConnections($, { op: 'list' })
    return {}
  })

  on('command.run', { command: councilCommand }, async ($) => {
    await $.ui.open({ id: councilPaneId, title: 'AccordCode Council', focus: true, closeOnEscape: true })
    let nativeSession
    try {
      const { transcriptPath } = await $.session.info()
      nativeSession = transcriptPath.match(/(?:^|\/)([a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12})\.jsonl$/i)?.[1]
    } catch {
      // The client may run without a transcript.
    }
    if (nativeSession) await invoke($, { op: 'council_attach', claude_session_id: nativeSession })
    await invoke($, { op: 'list' })
    await invoke($, { op: 'council_status' })
    return {}
  })

  on('ui.render', { component: 'Pane' }, ($, e, next) => {
    if (e.requestId === councilPaneId) return renderCouncil($, e)
    if (e.requestId === paneId) return renderConnections($, e)
    return next(e)
  })
}
