'use strict'
const { invoke } = window.__TAURI__.core
const content = document.querySelector('#content')
const toast = document.querySelector('#toast')
const dialog = document.querySelector('#confirm')
const esc = s => String(s).replace(/[&<>"']/g, c => '&#' + c.charCodeAt() + ';')
const number = n => n.toLocaleString('es-ES')
const statuses = {
  pending: ['En cola', 'info'], partial: ['Leyendo', 'info'], waiting: ['En espera', 'warn'],
  paused: ['En pausa', 'warn'], complete: ['Completo', 'good'], failed: ['Fallido', 'bad'], cancelled: ['Cancelado', '']
}
const causes = {
  quota: 'El proveedor ha pedido esperar. MailHerd seguirá solo.', interrupted: 'La lectura se ha interrumpido.',
  storage: 'No se ha podido guardar en el disco.', 'cursor-expired': 'El recorrido ha caducado y vuelve a empezar.',
  malformed: 'El proveedor ha enviado una respuesta no válida.', 'cursor-cycle': 'El proveedor repite las mismas páginas.',
  revoked: 'El acceso ha caducado. Conecta de nuevo la cuenta.', user: 'Detenido a petición tuya.',
  'api-disabled': 'La API de Gmail no está activada en tu proyecto de Google. Actívala, espera unos minutos y pulsa Reanudar.'
}
const genericCauses = {
  quota: causes.quota, interrupted: causes.interrupted, storage: causes.storage,
  'cursor-expired': causes['cursor-expired'], malformed: causes.malformed,
  'cursor-cycle': causes['cursor-cycle'], revoked: causes.revoked, user: causes.user
}
const imapCauses = {
  quota: 'El servidor ha pedido esperar. MailHerd seguirá solo.', interrupted: 'La lectura se ha interrumpido.',
  storage: 'No se ha podido guardar en el disco.', 'cursor-expired': 'El recorrido ha caducado y vuelve a empezar.',
  malformed: 'El servidor ha enviado una respuesta no válida.', 'cursor-cycle': 'El servidor repite las mismas páginas.',
  revoked: 'El acceso ha caducado. Conecta de nuevo la cuenta.', user: 'Detenido a petición tuya.'
}
const outlookCauses = {
  ...genericCauses,
  quota: 'Microsoft ha pedido esperar. MailHerd seguirá solo.',
  malformed: 'Microsoft ha enviado una respuesta no válida.', 'cursor-cycle': 'Microsoft repite las mismas páginas.'
}
const causesOf = { gmail: causes, imap: imapCauses, outlook: outlookCauses }
const kept = ' Google puede conservar el permiso nuevo. Quítalo en los permisos de tu cuenta de Google.'
const errors = {
  denied: 'La cuenta no está conectada.', changed: 'El estado ha cambiado. Inténtalo de nuevo.',
  storage: 'No se ha podido acceder a los datos locales.',
  unreadable: 'No se ha podido leer el acceso guardado. Conecta de nuevo la cuenta.',
  unsupported: 'Esta versión solo puede conectar cuentas de Gmail en Windows.',
  browser: 'No se ha podido abrir el navegador.',
  'authorization-in-progress': 'Ya hay una conexión en marcha.',
  cancelled: 'Conexión cancelada.', 'timed-out': 'Han pasado cinco minutos sin terminar en el navegador. Inténtalo de nuevo.',
  'authorization-denied': 'No has dado permiso en Google. No se ha conectado nada.',
  'scope-mismatch': 'Google ha concedido un permiso distinto del pedido. No se ha conectado nada.',
  'scope-mismatch-kept': 'Google ha concedido un permiso distinto del pedido y no se ha usado.' + kept,
  'address-mismatch': 'Has entrado en Google con otra cuenta. Repite con la que quieres conectar de nuevo.',
  'address-mismatch-kept': 'Has entrado en Google con otra cuenta.' + kept,
  'grant-kept': 'No se ha podido conectar la cuenta.' + kept,
  'shared-grant-kept': 'No se ha conectado la cuenta y Google puede conservar su permiso. Quítalo solo si esa cuenta no está conectada en MailHerd.',
  'account-exists-kept': 'Esa cuenta ya está conectada. Google puede conservar además un permiso nuevo que no se usa. Si ves dos, quita el más reciente.',
  'account-exists': 'Esa cuenta ya está conectada.', 'unknown-account': 'Esa cuenta ya no está en MailHerd.',
  'web-client': 'El archivo es de una aplicación web. Crea uno de tipo Aplicación de escritorio.',
  'invalid-client-file': 'El archivo no es el que descarga Google para una aplicación de escritorio.',
  'invalid-client': 'Google no reconoce ese archivo. Descárgalo de nuevo.',
  revoked: 'Google ha retirado el acceso. Inténtalo de nuevo.',
  interrupted: 'No se ha podido hablar con Google. Comprueba la conexión a internet.', quota: 'Google ha pedido esperar. Inténtalo dentro de unos minutos.',
  malformed: 'Google ha enviado una respuesta no válida.',
  'api-disabled': 'Activa la API de Gmail en tu proyecto de Google, espera unos minutos e inténtalo de nuevo.'
}
const commonErrors = {
  denied: 'La cuenta no está conectada.', changed: 'El estado ha cambiado. Inténtalo de nuevo.',
  storage: 'No se ha podido acceder a los datos locales.',
  unreadable: 'No se ha podido leer el acceso guardado. Conecta de nuevo la cuenta.',
  unsupported: 'Esta versión solo puede conectar cuentas en Windows.',
  'authorization-in-progress': 'Ya hay una conexión en marcha.',
  cancelled: 'Conexión cancelada.', 'timed-out': 'La conexión ha tardado demasiado. Inténtalo de nuevo.',
  'account-exists': 'Esa cuenta ya está conectada.', 'unknown-account': 'Esa cuenta ya no está en MailHerd.',
  interrupted: 'La conexión se ha interrumpido. Inténtalo de nuevo.',
  quota: 'El servidor ha pedido esperar. Inténtalo dentro de unos minutos.',
  revoked: 'El acceso ha caducado. Conecta de nuevo la cuenta.',
  malformed: 'El servidor ha enviado una respuesta no válida.',
  'unknown-provider': 'MailHerd no reconoce el tipo de esta cuenta. No se ha cambiado nada.',
  invalid: 'Revisa los datos e inténtalo de nuevo.'
}
const imapErrors = {
  ...commonErrors,
  unreadable: 'No se ha podido leer la contraseña guardada. Conecta de nuevo la cuenta.',
  unsupported: 'Esta versión solo puede conectar cuentas de IMAP en Windows.',
  interrupted: 'No se ha podido hablar con el servidor. Comprueba la conexión a internet.',
  quota: 'El servidor ha pedido esperar. Inténtalo dentro de unos minutos.',
  revoked: 'El servidor ha rechazado el acceso. Conecta de nuevo la cuenta.',
  malformed: 'El servidor ha enviado una respuesta no válida.',
  'address-mismatch': 'La dirección o el servidor no son los de esa cuenta. No se ha cambiado nada.',
  'address-mismatch-kept': 'La dirección o el servidor no son los de esa cuenta. No se ha cambiado nada.',
  certificate: 'El certificado del servidor no es válido o no coincide con su nombre.',
  unreachable: 'No se ha podido conectar con el servidor. Revisa el nombre y la conexión a internet.',
  'login-rejected': 'El servidor ha rechazado el usuario o la contraseña.',
  'not-read-only': 'El servidor no ha abierto la carpeta en solo lectura. No se ha conectado nada.',
  'unsupported-server': 'Este servidor no permite conectar la cuenta como MailHerd necesita.',
  'use-gmail': 'Las cuentas de Gmail tienen su propia conexión. Usa Añadir cuenta de Gmail.',
  'use-outlook': 'Las cuentas de Outlook tendrán su propia conexión más adelante. Todavía no se pueden conectar.'
}
const outlookKept = ' El permiso puede quedar en tu cuenta de Microsoft. Quítalo allí si no vas a usarlo.'
const outlookErrors = {
  ...commonErrors,
  unsupported: 'Esta versión solo puede conectar cuentas de Outlook en Windows.',
  browser: errors.browser, 'timed-out': errors['timed-out'],
  'outlook-unavailable': 'Esta versión todavía no puede conectar cuentas de Outlook.',
  'authorization-denied': 'No has dado permiso en Microsoft. No se ha conectado nada.',
  'scope-mismatch-kept': 'Microsoft ha concedido un permiso distinto del pedido y no se ha usado.' + outlookKept,
  'address-mismatch': 'Has entrado en Microsoft con otra cuenta. Repite con la que quieres conectar de nuevo.',
  'address-mismatch-kept': 'Has entrado en Microsoft con otra cuenta.' + outlookKept,
  'grant-kept': 'No se ha conectado la cuenta.' + outlookKept,
  'invalid-client': 'Microsoft no reconoce esta versión de MailHerd.',
  revoked: 'Microsoft ha retirado el acceso. Inténtalo de nuevo.',
  interrupted: 'No se ha podido hablar con Microsoft. Comprueba la conexión a internet.',
  quota: 'Microsoft ha pedido esperar. Inténtalo dentro de unos minutos.',
  malformed: 'Microsoft ha enviado una respuesta no válida.'
}
const errorsOf = { gmail: errors, imap: imapErrors, outlook: outlookErrors }
const errorText = (provider, code) => {
  const key = String(code)
  if (key === 'use-outlook' && outlookAvailable) return 'Las cuentas de Outlook tienen su propia conexión. Usa Añadir cuenta de Outlook.'
  return errorsOf[provider]?.[key] ?? commonErrors[key] ?? 'Se ha producido un error inesperado.'
}
const accepted = 'Google ha aceptado retirar el permiso, aunque puede tardar unos minutos en aplicarlo.'
const reasons = {
  interrupted: 'No ha respondido a tiempo.', unreadable: 'No se ha podido leer el acceso guardado.',
  'invalid-client': 'Ya no reconoce el archivo de acceso.', malformed: 'Ha dado una respuesta inesperada.'
}
const stillLive = 'Google no ha confirmado la retirada del permiso. Quítalo en los permisos de tu cuenta de Google.'
/** Question asked before each command that cannot be undone. */
const questions = {
  disconnect: ['¿Desconectar esta cuenta?', 'MailHerd dejará de leerla, borrará su acceso y pedirá a Google que lo retire. Se conserva el último inventario completo, si lo hay.', 'Desconectar'],
  delete_data: ['¿Borrar esta cuenta de MailHerd?', 'Se borrarán su acceso y sus inventarios de este equipo. Tu correo no cambia.', 'Borrar'],
  remove_samples: ['¿Quitar las cuentas de ejemplo?', 'Se borrarán sus inventarios inventados. Tus otras cuentas no cambian.', 'Quitar']
}
const imapQuestions = {
  disconnect: ['¿Desconectar esta cuenta?', 'MailHerd dejará de leerla y borrará la contraseña de este equipo. No puede anularla en tu proveedor. Se conserva el último inventario completo, si lo hay.', 'Desconectar'],
  delete_data: ['¿Borrar esta cuenta de MailHerd?', 'Se borrarán la contraseña y los inventarios de este equipo. Tu correo no cambia.', 'Borrar']
}
const outlookQuestions = {
  disconnect: ['¿Desconectar esta cuenta?', 'MailHerd dejará de leerla y borrará su acceso de este equipo. No puede retirar el permiso en Microsoft; te dirá dónde quitarlo. Se conserva el último inventario completo, si lo hay.', 'Desconectar'],
  delete_data: questions.delete_data
}
const outlookPermission = 'El permiso sigue en tu cuenta de Microsoft. Quítalo allí si no vas a conectarla de nuevo.'
const button = (label, command, account, style = '', page = '') =>
  '<button class="btn ' + style + '" data-command="' + command + '"' + (account ? ' data-account="' + esc(account) + '"' : '') +
  (page ? ' data-page="' + page + '"' : '') + '>' + label + '</button>'

const isGmail = account => account.provider === 'gmail'
const isImap = account => account.provider === 'imap'
const isOutlook = account => account.provider === 'outlook'
const parseImapAccount = id => {
  const raw = String(id).replace(/^imap:/, '')
  const at = raw.indexOf(':')
  return at < 0 ? null : { host: raw.slice(0, at), address: raw.slice(at + 1) }
}
const active = report => ['pending', 'partial', 'waiting'].includes(report.status) && report.cutoff

function actions({ account, report }) {
  const list = []
  const gmail = isGmail(account)
  const imap = isImap(account)
  const outlook = isOutlook(account)
  const sample = account.provider === 'synthetic'
  if (!gmail && !imap && !outlook && !sample) return ''
  if (active(report)) list.push(button('Pausar', 'pause', account.id))
  else if (account.state === 'connected') {
    list.push(report.status === 'paused' ? button('Reanudar', 'resume', account.id, 'primary')
      : button(report.complete ? 'Repetir inventario' : 'Empezar inventario', 'start', account.id))
  }
  if (gmail) {
    if (report.cause === 'api-disabled') list.push(button('Abrir la API de Gmail', 'open_page', '', '', 'api'))
    if (account.state !== 'connected') list.push(button('Conectar de nuevo', 'add_gmail', account.id, 'primary'))
    if (account.state !== 'disconnected') list.push(button('Desconectar', 'disconnect', account.id))
    list.push(button('Borrar', 'delete_data', account.id))
  }
  if (imap) {
    if (account.state !== 'connected') list.push(button('Conectar de nuevo', 'reconnect_imap', account.id, 'primary'))
    if (account.state !== 'disconnected') list.push(button('Desconectar', 'disconnect', account.id))
    list.push(button('Borrar', 'delete_data', account.id))
  }
  if (outlook) {
    if (account.state !== 'connected' && outlookAvailable) list.push(button('Conectar de nuevo', 'add_outlook', account.id, 'primary'))
    if (account.state !== 'disconnected') list.push(button('Desconectar', 'disconnect', account.id))
    list.push(button('Borrar', 'delete_data', account.id))
  }
  return list.join('')
}
function size(bytes) {
  const units = ['KiB', 'MiB', 'GiB']
  let value = bytes / 1024
  while (value >= 1024 && units.length > 1) { value /= 1024; units.shift() }
  return value.toLocaleString('es-ES', { maximumFractionDigits: 1 }) + ' ' + units[0]
}
/** A run stopped by a disconnection has nothing new to say. The detail chooses the same. */
const reportShown = ({ account, report, published }) => account.state !== 'connected' && published ? published : report
function card(item) {
  const { account, report, published } = item
  const [label, tone] = account.state === 'connected' ? statuses[report.status]
    : account.state === 'disconnected' ? ['Desconectada', ''] : ['Falta conectar', 'bad']
  const shownReport = reportShown(item)
  const figures = [['Mensajes', shownReport.processed], ...(isImap(account) ? [] : [['Hilos', shownReport.threads]]), ['Sin leer', shownReport.unread],
    ['Leídos', shownReport.read],
    // Outlook does not state it with the read permission MailHerd asks for.
    ['Tamaño estimado', isOutlook(account) ? 'Sin dato' : size(shownReport.estimatedBytes)]]
  const notes = [
    (causesOf[account.provider] ?? genericCauses)[report.cause],
    shownReport.missing && !isOutlook(account) && 'Tamaño desconocido en ' + number(shownReport.missing) + '.',
    shownReport.unknownRead && 'Estado de lectura desconocido en ' + number(shownReport.unknownRead) + '.',
    shownReport.excludedAfterCutoff && number(shownReport.excludedAfterCutoff) + ' posteriores a la fecha de corte, sin incluir.',
    !report.complete && published && shownReport !== published && 'Sigue disponible el último inventario completo, con ' + number(published.processed) + ' mensajes.'
  ].filter(Boolean)
  const senders = shownReport.topSenders ?? []
  return '<section class="card pad" aria-label="' + esc(account.displayName) + '"><div class="between"><h2>' + esc(account.displayName) +
    '</h2><span class="tag ' + tone + '">' + label + '</span></div>' +
    (['pending', 'partial'].includes(report.status) && active(report) ? '<progress aria-label="Inventario en curso"></progress>' : '') +
    '<dl class="figures">' + figures.map(([k, v]) => '<div><dt>' + k + '</dt><dd>' + (typeof v === 'number' ? number(v) : v) + '</dd></div>').join('') + '</dl>' +
    (senders.length ? '<ul class="senders">' + senders.map(({ sender, count }) => '<li><span>' + esc(sender ?? 'Remitente desconocido') + '</span><b>' + number(count) + '</b></li>').join('') + '</ul>' : '') +
    notes.map(n => '<p>' + n + '</p>').join('') + '<div class="row">' + (shownReport.processed ? button('Ver detalle', 'show_detail', account.id) : '') + actions(item) + '</div></section>'
}
const connecting = provider => '<section class="card pad connect"><h2>Termina en el navegador</h2>' +
  '<p>Entra con la cuenta que quieres conectar y acepta el permiso. MailHerd volverá a mostrarse al terminar. Tienes cinco minutos.</p>' +
  (provider === 'outlook' ? '<p>El permiso de Microsoft permite leer los datos básicos del correo. MailHerd solo pide remitentes, fechas y si cada mensaje está leído. No pide asuntos ni contenido, y no puede cambiar tu correo.</p>' : '') +
  '<div class="row">' + button('Cancelar conexión', 'cancel_gmail') + '</div></section>'
const guide = '<section class="card pad connect"><h2>Añadir una cuenta de Gmail</h2>' +
  '<p>Google pide que cada persona cree su propio acceso. Repite estos pasos con cada cuenta.</p><ol>' +
  '<li>Abre la página de Google y comprueba arriba a la derecha que has entrado con la cuenta correcta. Crea un proyecto y elige <b>Aplicación de escritorio</b>. ' + button('Abrir Google', 'open_page', '', '', 'project') + '</li>' +
  '<li>Descarga el archivo con los datos del cliente. No lo compartas.</li>' +
  '<li>Activa la API de Gmail en ese mismo proyecto. ' + button('Abrir la API de Gmail', 'open_page', '', '', 'api') + '</li>' +
  '<li>Elige aquí el archivo y acepta el permiso en el navegador.</li></ol>' +
  '<p>MailHerd verá remitentes, fechas, etiquetas y tamaños. No pide permiso para leer el contenido ni para cambiar tu correo.</p>' +
  '<div class="row">' + button('Elegir archivo y conectar', 'add_gmail', '', 'primary') + button('Ahora no', 'hide_guide') + '</div></section>'
const addButtons = () => button('Añadir cuenta de Gmail', 'show_guide', '', 'primary') +
  (outlookAvailable ? button('Añadir cuenta de Outlook', 'add_outlook') : '') + button('Añadir otra cuenta (IMAP)', 'show_imap')
const welcome = () => '<section class="start"><img src="brand/argos.svg" alt=""><h1>Tu correo. Tus reglas.</h1>' +
  '<p>MailHerd hace un inventario de tu correo sin cambiar nada. Los datos se guardan solo en este equipo.</p><div class="row">' +
  addButtons() + button('Probar con cuentas de ejemplo', 'setup_sample') + '</div></section>'

function page({ items, authorizing, authorizingProvider }) {
  const panel = authorizing ? (['gmail', 'outlook'].includes(authorizingProvider) ? connecting(authorizingProvider) : '') : guideOpen ? guide : ''
  if (!items.length) return panel || welcome()
  const total = items.reduce((n, i) => n + reportShown(i).processed, 0)
  const gmail = items.filter(i => i.account.provider === 'gmail').length
  const imap = items.filter(i => i.account.provider === 'imap').length
  const outlook = items.filter(i => i.account.provider === 'outlook').length
  const samples = items.filter(i => i.account.provider === 'synthetic').length
  const other = items.length - gmail - imap - outlook - samples
  const parts = [
    gmail && number(gmail) + ' de Gmail', outlook && number(outlook) + ' de Outlook', imap && number(imap) + ' de IMAP',
    samples && number(samples) + ' de ejemplo', other && number(other) + ' de otra cuenta'
  ].filter(Boolean)
  const names = parts.length > 1 ? parts.slice(0, -1).join(', ') + ' y ' + parts.at(-1) : parts[0] || ''
  return '<div class="title"><h1>Inventario</h1><p>Cuentas: ' + names + ' · ' + number(total) +
    ' mensajes · Solo lectura. Al cerrar la ventana, MailHerd sigue en la bandeja del sistema.</p><div class="row">' +
    (items.length > 1 && total ? button('Ver todas juntas', 'show_detail') : '') +
    (panel ? '' : addButtons()) +
    (samples ? button('Quitar cuentas de ejemplo', 'remove_samples') : '') + '</div></div>' + panel +
    '<div class="grid">' + items.map(card).join('') + '</div>'
}

let shown
let guideOpen = false
// Whether this build carries the MailHerd registration at Microsoft.
let outlookAvailable = false
let overviewItems = []
const imapDialog = document.querySelector('#imap')
const imapForm = document.querySelector('#imap-form')
const imapAddress = document.querySelector('#imap-address')
const imapHost = document.querySelector('#imap-host')
const imapPassword = document.querySelector('#imap-password')
const imapUsername = document.querySelector('#imap-username')
const imapError = document.querySelector('#imap-error')
const imapWaiting = document.querySelector('#imap-waiting')
const imapSubmit = document.querySelector('#imap-submit')
const imapCancel = document.querySelector('#imap-cancel')
let imapAccountId = null
let imapBusy = false
let imapAttempt = 0

function accountProvider(id) {
  const item = overviewItems.find(entry => entry.account.id === id)
  if (item) return item.account.provider
  const text = String(id)
  if (text.startsWith('gmail:')) return 'gmail'
  if (text.startsWith('imap:')) return 'imap'
  if (text.startsWith('outlook:')) return 'outlook'
  return ''
}

async function refresh() {
  try {
    const data = await invoke('overview')
    overviewItems = data.items
    outlookAvailable = data.outlookAvailable
    followDetail()
    const html = page(data)
    if (html === shown) return
    // Keep keyboard focus on the same control when the page is redrawn.
    const { command, account, page: target } = document.activeElement?.dataset ?? {}
    content.innerHTML = shown = html
    if (!command) return
    const same = [...content.querySelectorAll('[data-command]')].filter(b => b.dataset.account === account)
    ;(same.find(b => b.dataset.command === command && b.dataset.page === target) ?? (account && same[0]))?.focus?.()
  } catch (error) { fail(error) }
}
function fail(error, provider) {
  const code = String(error)
  say(errorText(provider, code), code.endsWith('-kept') && provider)
}
const permissionPages = { gmail: ['Abrir los permisos de Google', 'connections'], outlook: ['Abrir los permisos de Microsoft', 'outlook-connections'] }
/** `permissions`: provider whose permission page helps with this message. */
function say(text, permissions) {
  toast.textContent = text
  const page = permissionPages[permissions]
  if (page) toast.insertAdjacentHTML('beforeend', '<br>' + button(page[0], 'open_page', '', '', page[1]))
}

function questionsFor(command, provider) {
  const map = { imap: imapQuestions, outlook: outlookQuestions }[provider] ?? questions
  return map[command]
}
function confirmed(command, account, provider) {
  const [title, text, accept] = questionsFor(command, provider)
  const label = !account ? '' : provider === 'imap' ? parseImapAccount(account)?.address ?? '' : account.replace(/^(gmail|outlook):/, '')
  dialog.querySelector('h2').textContent = title
  dialog.querySelector('#confirm-text').textContent = (account && label ? label + '. ' : '') + text
  dialog.querySelector('[value=yes]').textContent = accept
  dialog.returnValue = ''
  dialog.showModal()
  return new Promise(resolve => dialog.addEventListener('close', () => resolve(dialog.returnValue === 'yes'), { once: true }))
}

function setImapFieldsDisabled(disabled) {
  for (const input of [imapAddress, imapHost, imapPassword, imapUsername]) input.disabled = disabled
  imapSubmit.disabled = disabled
}
function setImapBusy(busy) {
  imapBusy = busy
  setImapFieldsDisabled(busy)
  imapWaiting.hidden = !busy
}
function openImap(account) {
  toast.textContent = ''
  imapAttempt++
  imapAccountId = account || null
  imapError.textContent = ''
  imapPassword.value = ''
  imapUsername.value = ''
  const parsed = account ? parseImapAccount(account) : null
  imapAddress.value = parsed ? parsed.address : ''
  imapHost.value = parsed ? parsed.host : ''
  imapAddress.readOnly = Boolean(account)
  imapHost.readOnly = Boolean(account)
  imapDialog.querySelector('h2').textContent = account ? 'Conectar de nuevo la cuenta IMAP' : 'Añadir cuenta IMAP'
  // The user name is not kept after disconnecting, so it is offered again.
  imapDialog.querySelector('details').open = Boolean(account)
  setImapBusy(false)
  imapDialog.showModal()
  ;(account ? imapPassword : imapAddress).focus()
}
function closeImap() {
  imapAttempt++
  imapBusy = false
  imapAccountId = null
  imapPassword.value = ''
  imapUsername.value = ''
  imapAddress.value = ''
  imapHost.value = ''
  imapAddress.readOnly = false
  imapHost.readOnly = false
  imapError.textContent = ''
  imapWaiting.hidden = true
  setImapFieldsDisabled(false)
  if (imapDialog.open) imapDialog.close()
}
function cancelImap() {
  const wasBusy = imapBusy
  closeImap()
  // One connection at a time: the same command cancels any provider.
  if (wasBusy) invoke('cancel_gmail').catch(error => fail(error, 'imap'))
}
imapDialog.addEventListener('cancel', event => {
  event.preventDefault()
  cancelImap()
})
document.addEventListener('keydown', event => {
  if (event.key !== 'Escape' || !imapDialog.open) return
  event.preventDefault()
  cancelImap()
})
imapDialog.addEventListener('close', () => { imapPassword.value = '' })
imapCancel.addEventListener('click', cancelImap)
imapForm.addEventListener('submit', async event => {
  event.preventDefault()
  if (imapBusy) return
  imapError.textContent = ''
  const attempt = ++imapAttempt
  const account = imapAccountId
  setImapBusy(true)
  try {
    const pending = invoke('add_imap', {
      address: imapAddress.value.trim(),
      host: imapHost.value.trim(),
      username: imapUsername.value || null,
      password: imapPassword.value,
      account
    })
    imapPassword.value = ''
    await pending
    if (attempt !== imapAttempt) {
      // Cancelling came too late: the account is there and must not surprise.
      say('La cuenta ya se había conectado antes de cancelar. Si no la quieres, pulsa Desconectar o Borrar.')
      await refresh()
      return
    }
    closeImap()
    say('Cuenta conectada. El inventario ha empezado.')
    await refresh()
  } catch (error) {
    imapPassword.value = ''
    if (attempt !== imapAttempt) return
    setImapBusy(false)
    imapError.textContent = errorText('imap', error)
    imapPassword.focus()
  }
})

const detail = document.querySelector('#detail')
const detailTitle = document.querySelector('#detail-title')
const detailState = document.querySelector('#detail-state')
const detailSearch = document.querySelector('#detail-search')
const detailCount = document.querySelector('#detail-count')
const detailSenders = document.querySelector('#detail-senders')
const detailMonths = document.querySelector('#detail-months')
/** Open view: { account, attempt, loading, drawn }. No account means all of them. */
let detailView = null
let searchTimer

const plural = (n, one, many) => number(n) + ' ' + (n === 1 ? one : many)
const day = ms => new Date(ms).toLocaleDateString('es-ES', { dateStyle: 'long', timeZone: 'UTC' })
const monthName = period => new Date(period + '-01T00:00:00Z').toLocaleDateString('es-ES', { month: 'long', timeZone: 'UTC' })
/** Redraws only what changed, to keep the selection and the scroll. */
const drawn = new WeakMap()
function put(element, html) {
  if (drawn.get(element) === html) return false
  drawn.set(element, html)
  element.innerHTML = html
  return true
}
/** What the overview says about the accounts in view: a change asks for the detail again. */
const detailKey = ({ account }) => JSON.stringify(overviewItems.filter(i => !account || i.account.id === account)
  .map(i => { const r = reportShown(i); return [i.account.id, i.account.state, r.status, r.processed, r.cutoff] }))

function accountNote(entry) {
  if (entry.fromPublished) return 'Último inventario completo'
  if (entry.complete) return 'Completo'
  return entry.cutoff ? 'Sin completar' : 'Sin inventario'
}
function detailSummary(data) {
  const total = '<p>' + plural(data.processed, 'mensaje', 'mensajes') + ' de ' + plural(data.distinctSenders, 'remitente conocido', 'remitentes conocidos')
  if (!data.combined) {
    const [entry] = data.accounts
    return total + (entry.cutoff ? ', hasta el ' + day(entry.cutoff) : '') + '.</p>' +
      (entry.fromPublished ? '<p>La cuenta no está conectada. Son los datos de su último inventario completo.</p>'
        : entry.complete ? '' : '<p>El inventario no está completo. Faltan mensajes por contar.</p>')
  }
  const partial = data.accounts.filter(a => !a.complete).length
  return total + '. Es la suma de ' + plural(data.accounts.length, 'cuenta', 'cuentas') + ': un mensaje que esté en dos cuentas cuenta dos veces.</p>' +
    (partial ? '<p>' + (partial === 1 ? 'Una cuenta no tiene' : number(partial) + ' cuentas no tienen') + ' el inventario completo. Faltan mensajes por contar.</p>' : '') +
    '<ul id="detail-accounts" class="senders">' + data.accounts.map(a => '<li><span>' + esc(a.account.displayName) + '<br><small>' + accountNote(a) +
      (a.cutoff ? ' · hasta el ' + day(a.cutoff) : '') + '</small></span><b>' + number(a.processed) + '</b></li>').join('') + '</ul>'
}
function detailCountText(data, query) {
  const known = data.senders.filter(s => s.sender !== null)
  const matches = query ? data.matchedSenders : data.distinctSenders
  const unknown = !query && data.unknownSenders ? ' Además, ' + plural(data.unknownSenders, 'mensaje', 'mensajes') + ' sin remitente conocido.' : ''
  if (!matches) return (query ? 'Ningún remitente coincide con la búsqueda.' : 'No hay remitentes conocidos.') + unknown
  const found = query ? plural(matches, 'remitente coincide', 'remitentes coinciden') : plural(matches, 'remitente', 'remitentes')
  return found + (known.length < matches ? '. Se muestran los ' + number(known.length) + ' con más mensajes; busca para encontrar el resto.' : '.') + unknown
}
function monthList(periods) {
  const years = new Map()
  const most = Math.max(...periods.map(p => p.period === null ? 0 : p.count))
  for (const { period, count } of periods.filter(p => p.period !== null).reverse()) {
    const year = period.slice(0, period.lastIndexOf('-'))
    const entry = years.get(year) ?? { total: 0, rows: '' }
    entry.total += count
    entry.rows += '<li><span>' + esc(monthName(period)) + '</span><div class="meter" aria-hidden="true"><div data-share="' + count / most + '"></div></div><b>' + number(count) + '</b></li>'
    years.set(year, entry)
  }
  const unknown = periods.find(p => p.period === null)
  return [...years].map(([year, { total, rows }]) => '<details data-year="' + esc(year) + '"><summary><span>' + esc(year) + '</span><b>' + number(total) + '</b></summary><ul class="months">' + rows + '</ul></details>').join('') +
    (unknown ? '<p>' + plural(unknown.count, 'mensaje', 'mensajes') + ' con fecha desconocida.</p>' : '')
}
function drawDetail(view, data, query) {
  put(detailState, detailSummary(data))
  put(detailCount, detailCountText(data, query))
  put(detailSenders, data.senders.filter(s => s.sender !== null)
    .map(({ sender, count }) => '<li><span>' + esc(sender) + '</span><b>' + number(count) + '</b></li>').join(''))
  const open = [...detailMonths.querySelectorAll('[open]')].map(d => d.dataset.year)
  const focused = document.activeElement?.closest?.('#detail-months details')?.dataset.year
  if (put(detailMonths, monthList(data.periods))) {
    const years = [...detailMonths.querySelectorAll('details')]
    for (const [index, year] of years.entries()) {
      year.open = view.drawn ? open.includes(year.dataset.year) : index === 0
      if (year.dataset.year === focused) year.firstElementChild.focus()
    }
    // The content policy refuses style attributes, not styles set from here.
    for (const bar of detailMonths.querySelectorAll('[data-share]')) bar.style.width = Math.max(bar.dataset.share * 100, 1) + '%'
  }
  view.drawn = true
}
async function loadDetail() {
  const view = detailView
  const attempt = ++view.attempt
  const query = detailSearch.value.trim()
  view.key = detailKey(view)
  view.loading = true
  try {
    const data = await invoke('detail', { account: view.account, query })
    if (view === detailView && attempt === view.attempt) drawDetail(view, data, query)
  } catch (error) {
    if (view !== detailView || attempt !== view.attempt) return
    closeDetail()
    // The detail never needs a connection: it is denied when the account is gone.
    fail(String(error) === 'denied' ? 'unknown-account' : error)
  } finally { if (attempt === view.attempt) view.loading = false }
}
function followDetail() {
  if (detailView && !detailView.loading && detailView.key !== detailKey(detailView)) loadDetail()
}
function openDetail(account) {
  clearTimeout(searchTimer)
  detailView = { account: account ?? null, attempt: 0, loading: false, drawn: false }
  detailSearch.value = ''
  for (const element of [detailState, detailSenders, detailMonths]) put(element, '')
  put(detailCount, 'Calculando…')
  detailTitle.textContent = account ? overviewItems.find(i => i.account.id === account)?.account.displayName ?? '' : 'Todas tus cuentas'
  content.hidden = true
  detail.hidden = false
  scrollTo(0, 0)
  detailTitle.focus()
  return loadDetail()
}
function closeDetail() {
  const { account } = detailView ?? {}
  clearTimeout(searchTimer)
  detailView = null
  detail.hidden = true
  content.hidden = false
  const opener = [...content.querySelectorAll('[data-command=show_detail]')].find(b => (b.dataset.account ?? null) === account)
  opener?.focus()
}
detailSearch.addEventListener('input', () => {
  clearTimeout(searchTimer)
  // An answer still on its way belongs to the previous text.
  if (detailView) detailView.attempt++
  searchTimer = setTimeout(() => { if (detailView) loadDetail() }, 200)
})

const connectProvider = command => ({ add_gmail: 'gmail', add_outlook: 'outlook' })[command]
async function run(command, account, target) {
  if (command === 'show_guide' || command === 'hide_guide') { guideOpen = command === 'show_guide'; return }
  if (command === 'show_detail') { await openDetail(account); return }
  if (command === 'close_detail') { closeDetail(); return }
  if (command === 'show_imap') { openImap(); return }
  if (command === 'reconnect_imap') { openImap(account); return }
  const provider = connectProvider(command) ?? (account ? accountProvider(account) : '')
  if (questionsFor(command, provider) && !await confirmed(command, account, provider)) return
  const args = { ...(account && { account }), ...(target && { page: target }), ...(command === 'start' && { request: crypto.randomUUID() }) }
  const result = await invoke(command, args)
  if (command === 'add_gmail' && result) { guideOpen = false; say('Cuenta conectada. El inventario ha empezado.') }
  if (command === 'add_outlook') say('Cuenta conectada. El inventario ha empezado.')
  if (command === 'disconnect') {
    if (result.provider === 'imap') say('Cuenta desconectada. La contraseña se ha borrado de este equipo. Si era una contraseña de aplicación, anúlala también en tu proveedor.')
    else if (result.provider === 'outlook') say('Cuenta desconectada. ' + outlookPermission, 'outlook')
    else say('Cuenta desconectada. ' + (result.revoked ? accepted : [stillLive, reasons[result.cause]].filter(Boolean).join(' ')), 'gmail')
  }
  if (command === 'delete_data') {
    if (provider === 'imap') say('Cuenta borrada. La contraseña se ha borrado de este equipo. Si era una contraseña de aplicación, anúlala también en tu proveedor.')
    else if (provider === 'outlook') say('Cuenta borrada. ' + outlookPermission, 'outlook')
    else say(result ? 'Cuenta borrada. ' + accepted : result === false ? 'Cuenta borrada. ' + stillLive
      : 'Cuenta borrada. Si no lo has hecho ya, revisa los permisos de tu cuenta de Google.', 'gmail')
  }
}

document.addEventListener('click', async event => {
  const target = event.target.closest('[data-command]')
  if (!target) return
  toast.textContent = ''
  const { command, account, page: opened } = target.dataset
  const provider = connectProvider(command) ?? (account ? accountProvider(account) : '')
  try { await run(command, account, opened) } catch (error) { fail(error, provider) }
  await refresh()
})
const scheme = matchMedia('(prefers-color-scheme: dark)')
const theme = () => { document.documentElement.dataset.theme = scheme.matches ? 'dark' : 'light' }
scheme.addEventListener('change', theme)
theme()
refresh()
setInterval(() => { if (!document.hidden) refresh() }, 1000)
