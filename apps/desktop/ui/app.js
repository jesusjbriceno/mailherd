'use strict'
const { invoke } = window.__TAURI__.core
const content = document.querySelector('#content')
const toast = document.querySelector('#toast')
const esc = s => String(s).replace(/[&<>"']/g, c => '&#' + c.charCodeAt() + ';')
const number = n => n.toLocaleString('es-ES')
const statuses = {
  pending: ['En cola', 'info'], partial: ['Leyendo', 'info'], waiting: ['En espera', 'warn'],
  paused: ['En pausa', 'warn'], complete: ['Completo', 'good'], failed: ['Fallido', 'bad'], cancelled: ['Cancelado', '']
}
const causes = {
  quota: 'El proveedor ha pedido esperar.', interrupted: 'La lectura se ha interrumpido.',
  storage: 'No se ha podido guardar en el disco.', 'cursor-expired': 'El recorrido ha caducado y vuelve a empezar.',
  malformed: 'El proveedor ha enviado una respuesta no válida.', 'cursor-cycle': 'El proveedor repite las mismas páginas.',
  revoked: 'El acceso ha caducado. Hay que volver a conectar la cuenta.', user: 'Detenido a petición tuya.'
}
const errors = {
  denied: 'La cuenta no está conectada.', changed: 'El estado ha cambiado. Inténtalo de nuevo.',
  storage: 'No se ha podido acceder a los datos locales.'
}
const button = (label, command, account, style = '') =>
  '<button class="btn ' + style + '" data-command="' + command + '"' + (account ? ' data-account="' + esc(account) + '"' : '') + '>' + label + '</button>'

function action({ account, report }) {
  if (['pending', 'partial', 'waiting'].includes(report.status) && report.cutoff) return button('Pausar', 'pause', account.id)
  if (account.state !== 'connected') return ''
  if (report.status === 'paused') return button('Reanudar', 'resume', account.id, 'primary')
  return button(report.complete ? 'Repetir inventario' : 'Empezar inventario', 'start', account.id)
}
function card(item) {
  const { account, report, published } = item
  const [label, tone] = statuses[report.status]
  const figures = [['Mensajes', report.processed], ['Hilos', report.threads], ['Sin leer', report.unread],
    ['Leídos', report.read], ['Tamaño estimado', (report.estimatedBytes / 1024).toLocaleString('es-ES', { maximumFractionDigits: 1 }) + ' KiB']]
  const notes = [
    causes[report.cause],
    report.missing && 'Tamaño desconocido en ' + number(report.missing) + '.',
    report.unknownRead && 'Estado de lectura desconocido en ' + number(report.unknownRead) + '.',
    report.excludedAfterCutoff && number(report.excludedAfterCutoff) + ' posteriores a la fecha de corte, sin incluir.',
    !report.complete && published && 'Sigue disponible el último inventario completo, con ' + number(published.processed) + ' mensajes.'
  ].filter(Boolean)
  const senders = Object.entries(report.senders).sort((a, b) => b[1] - a[1]).slice(0, 5)
  return '<section class="card pad" aria-label="' + esc(account.displayName) + '"><div class="between"><h2>' + esc(account.displayName) +
    '</h2><span class="tag ' + tone + '">' + label + '</span></div>' +
    (['pending', 'partial'].includes(report.status) ? '<progress aria-label="Inventario en curso"></progress>' : '') +
    '<dl class="figures">' + figures.map(([k, v]) => '<div><dt>' + k + '</dt><dd>' + (typeof v === 'number' ? number(v) : v) + '</dd></div>').join('') + '</dl>' +
    (senders.length ? '<ul class="senders">' + senders.map(([s, n]) => '<li><span>' + esc(s === 'unknown' ? 'Remitente desconocido' : s) + '</span><b>' + number(n) + '</b></li>').join('') + '</ul>' : '') +
    notes.map(n => '<p>' + n + '</p>').join('') + '<div class="row">' + action(item) + '</div></section>'
}
const welcome = '<section class="start"><img src="brand/argos.svg" alt=""><h1>Tu correo. Tus reglas.</h1>' +
  '<p>Esta versión de prueba usa cuatro buzones inventados. No se conecta a ninguna cuenta real y guarda los datos solo en este equipo.</p>' +
  button('Probar con cuentas de ejemplo', 'setup_sample', '', 'primary') + '</section>'

let shown
async function refresh() {
  try {
    const items = await invoke('overview')
    const total = items.reduce((n, i) => n + i.report.processed, 0)
    const html = items.length ? '<div class="title"><h1>Inventario</h1><p>' + number(items.length) + ' cuentas de ejemplo · ' + number(total) +
      ' mensajes · Solo lectura. Al cerrar la ventana, MailHerd sigue en la bandeja del sistema.</p></div><div class="grid">' + items.map(card).join('') + '</div>' : welcome
    if (html === shown) return
    // Keep keyboard focus on the same control when the cards are redrawn.
    const { command, account } = document.activeElement?.dataset ?? {}
    content.innerHTML = shown = html
    if (account) (content.querySelector('[data-command="' + command + '"][data-account="' + CSS.escape(account) + '"]') ??
      content.querySelector('[data-account="' + CSS.escape(account) + '"]'))?.focus()
  } catch (error) { fail(error) }
}
function fail(error) { toast.textContent = errors[error] ?? 'Se ha producido un error inesperado.' }

document.addEventListener('click', async event => {
  const target = event.target.closest('[data-command]')
  if (!target) return
  toast.textContent = ''
  const { command, account } = target.dataset
  try {
    await invoke(command, account ? { account, ...(command === 'start' && { request: crypto.randomUUID() }) } : {})
    await refresh()
  } catch (error) { fail(error) }
})
const scheme = matchMedia('(prefers-color-scheme: dark)')
const theme = () => { document.documentElement.dataset.theme = scheme.matches ? 'dark' : 'light' }
scheme.addEventListener('change', theme)
theme()
refresh()
setInterval(() => { if (!document.hidden) refresh() }, 1000)
