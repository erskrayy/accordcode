// The private plugin bundle prepends relayArgv for this AccordCode session.
const paneId = 'accordcode-connections'
const commandName = 'accord-connections'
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

export function register(on) {
  on('session.start', async ($, e, next) => {
    await $.command.register({ name: commandName, description: 'Manage AccordCode API connections' })
    return next(e)
  })

  on('command.run', { command: commandName }, async ($) => {
    await $.ui.open({ id: paneId, title: 'AccordCode connections', focus: true, closeOnEscape: true })
    await invokeConnections($, { op: 'list' })
    return {}
  })

  on('ui.render', { component: 'Pane' }, ($, e, next) => {
    if (e.requestId === paneId) return renderConnections($, e)
    return next(e)
  })
}
