'use strict'
// MH-P11: no network or persistent storage. Only the public sample is used.
const $ = s => document.querySelector(s)
const engine = createRuleEngine(ok => { if (!ok) throw Error('Regla no válida') })
const assets = '../../assets/brand/'
const esc = s => String(s).replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'})[c])
const paths = {
  resumen:'M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z',
  inventario:'M3 5h18v14H3z M3 6l9 7 9-7',
  analisis:'M4 20V10m5 10V4m5 16v-7m5 7V7',
  cuentas:'M20 21v-2a6 6 0 00-6-6h-4a6 6 0 00-6 6v2 M16 7a4 4 0 11-8 0 4 4 0 018 0',
  reglas:'M3 6h6m4 0h8M3 18h10m4 0h4M3 12h2m4 0h12 M13 6a2 2 0 11-4 0 2 2 0 014 0 M9 12a2 2 0 11-4 0 2 2 0 014 0 M17 18a2 2 0 11-4 0 2 2 0 014 0',
  simulador:'M9 3h6M10 3v7L4 19q-1 2 2 2h12q3 0 2-2l-6-9V3M8 14h8',
  suscripciones:'M4 4a16 16 0 0116 16M4 10a10 10 0 0110 10M7 19a2 2 0 11-4 0 2 2 0 014 0',
  cuarentena:'M12 2l9 4v5c0 5-4 9-9 11-5-2-9-6-9-11V6z M12 8v5m0 3v.1',
  protegido:'M12 2l9 4v5c0 5-4 9-9 11-5-2-9-6-9-11V6z M8 12l3 3 5-6',
  actividad:'M3 5v5h5M3 10a9 9 0 119 11q-5 0-8-5M12 7v5l4 2',
  configuracion:'M10 2h4l.7 2.7 2.1 1.2 2.8-.6 2 3.4-2 2v2.6l2 2-2 3.4-2.8-.6-2.1 1.2L14 22h-4l-.7-2.7-2.1-1.2-2.8.6-2-3.4 2-2v-2.6l-2-2 2-3.4 2.8.6 2.1-1.2zM15.5 12a3.5 3.5 0 11-7 0 3.5 3.5 0 017 0',
  luna:'M21 13a9 9 0 11-10-10 8 8 0 0010 10z',
  sol:'M16 12a4 4 0 11-8 0 4 4 0 018 0 M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1 1m12 12 1 1M5 19l1-1M18 6l1-1',
  ayuda:'M22 12a10 10 0 11-20 0 10 10 0 0120 0 M9 9a3 3 0 116 0c0 2-3 2-3 5m0 3v.1',
  down:'M6 9l6 6 6-6',right:'M9 6l6 6-6 6',arrow:'M3 12h17m-7-7 7 7-7 7',close:'M5 5l14 14M19 5L5 19',
  menu:'M3 5h18M3 12h18M3 19h18',plus:'M4 12h16M12 4v16',check:'M4 12l5 5L20 6',
  archivo:'M3 4h18v5H3zM5 9v11h14V9M10 13h4',
  disco:'M6 4h12l4 11v5H2v-5z M2 14h20M6 17h1m3 0h1',
  unread:'M14 5H3v14h18v-9M3 6l9 7 4-3M22 5a3 3 0 11-6 0 3 3 0 016 0',
  tienda:'M3 10l2-7h14l2 7q-2 5-6 1-3 4-6 0-4 4-6-1zM5 12v9h14v-9M10 21v-6h4v6',
  build:'M7 7l-5 5 5 5M17 7l5 5-5 5M14 4l-4 16',
  refresh:'M21 4v6h-6M3 20v-6h6M4 9a8 8 0 0116-1M20 15a8 8 0 01-16 1',
  buscar:'M17 10a7 7 0 11-14 0 7 7 0 0114 0M15 15l6 6',
  play:'M6 4l14 8-14 8z',
  editar:'M4 16L17 3l4 4L8 20l-5 1z M14 6l4 4',
  inicio:'M3 10l9-8 9 8v11h-7v-7h-4v7H3z'
}
const icon = name => '<svg class="i" aria-hidden="true" viewBox="0 0 24 24"><path d="'+paths[name]+'"/></svg>'
const btn = (label,cmd,i='',style='btn') => '<button class="'+style+'" data-click="'+esc(cmd)+'">'+(i?icon(i):'')+esc(label)+'</button>'
const ib = (label,cmd,i) => '<button class="icon" title="'+label+'" aria-label="'+label+'" data-click="'+cmd+'">'+icon(i)+'</button>'
const go = (page,text,cls='plain') => '<a class="'+cls+'" href="#'+page+'">'+esc(text)+icon('arrow')+'</a>'
const tag = (text,c='',i='') => '<span class="tag '+c+'">'+(i?icon(i):'')+esc(text)+'</span>'
const tile = (i,c) => '<span class="tile '+c+'">'+icon(i)+'</span>'
const section = (name,link='') => '<div class="section between"><h2>'+esc(name)+'</h2>'+link+'</div>'
const options = (dict,val) => Object.entries(dict).map(([v,t])=>'<option value="'+esc(v)+'" '+(val===v?'selected':'')+'>'+esc(t)+'</option>').join('')
const select = (key,label,dict,val) => '<select id="'+key+'" aria-label="'+label+'">'+options(dict,val)+'</select>'
const names = {resumen:'Resumen',inventario:'Inventario',analisis:'Análisis',cuentas:'Cuentas',reglas:'Reglas',simulador:'Simulador',suscripciones:'Suscripciones',cuarentena:'Cuarentena',actividad:'Actividad',configuracion:'Configuración',inicio:'Bienvenida'}
const accounts = {A:'Personal',B:'Trabajo'}
const actions = {archive:'Archivar',protect:'Proteger',classify:'Clasificar',move:'Mover',quarantine:'Cuarentena',label:'Etiquetar',reviewSubscription:'Revisar suscripción'}
const kinds = {invoice:'Factura',offer:'Oferta',newsletter:'Boletín',success:'Compilación correcta',failed:'Compilación fallida',other:'Otro mensaje'}
const reasons = {protected:'Protegido','protection-unknown':'Protección incierta',conflict:'Conflicto','location-unknown':'Destino incierto',incomplete:'Datos incompletos','no-match':'Sin coincidencia',simulation:'Propuesta'}
const types = {all:'Todos',review:'Propuestas y avisos',simulation:'Propuestas',protected:'Protegidos',unread:'Sin leer',conflict:'Conflictos',other:'Sin coincidencia'}
const titles = {'conservar-documentos':'Proteger facturas y alertas','revisar-tienda':'Ofertas de 30 días o más','compilaciones-correctas':'Compilaciones correctas','revisar-boletines':'Detectar boletines'}
const ruleTitle = r => Object.hasOwn(titles,r.id) && sample.example.rules.some(x=>JSON.stringify(x)===JSON.stringify(r)) ? titles[r.id] : r.id
const sources = {store:['Tienda','tienda','yellow'],build:['Desarrollo','build','lilac'],news:['Boletín','suscripciones','blue']}
const day = m => new Date(m.received).toLocaleDateString('es-ES',{day:'numeric',month:'short',timeZone:'UTC'})
const amount = n => (n/1024).toLocaleString('es-ES')+' KiB'
const sum = list => list.reduce((s,m)=>s+(m.estimatedBytes??0),0)
const size = m => m.estimatedBytes==null?'Desconocido':amount(m.estimatedBytes)+' estimado'
function fresh(){
  return {versions:[{...structuredClone(sample.example),off:[]}],held:[],seen:false,partial:false,
    events:['Inventario de ejemplo disponible · versión 1']}
}
let stores={A:fresh(),B:fresh()}, account='A', page, state, version, rows, preview, scope
let filter='all', query='', sender='', order='recent', toastTimer, previous
const setPage = name => {location.hash=name}
function log(text){state.events.unshift(text)}
function resetFilters(){filter='all';query='';sender='';order='recent'}
function compute(){
  state = stores[account]
  version = state.versions.at(-1)
  const rules = version.rules.filter(r=>!version.off.includes(r.id))
  const data = sample.fixture.filter(m=>m.account===account)
  scope=state.partial?data.slice(0,6):data
  const ctx={simulation:'ready', account, revision:state.partial?'parcial':'completa',cutoff:sample.cutoff,
    capability:e=>['reviewSubscription','classify'].includes(e.action)?'ready':'unsupported'}
  const results=rules.length?engine.simulate({schema:1,revision:version.revision,rules},scope,ctx):[]
  rows=scope.map((m,i)=>({...m,...(results[i]||{reason:'no-match',proposals:[],trace:[]})}))
  preview=rows.filter(m=>m.proposals.length)
}
function notify(text){
  const node=$('#toast')
  node.textContent=text
  clearTimeout(toastTimer)
  toastTimer=setTimeout(()=>node.textContent='',3600)
}
function nav(k){
  const n=k==='simulador'?preview.length:k==='cuarentena'?state.held.length:0
  return '<a class="nav" href="#'+k+'" '+(page===k?'aria-current="page"':'')+'>'+icon(k)+names[k]+(n?'<span class="count">'+n+'</span>':'')+'</a>'
}
const dark=()=>document.documentElement.dataset.theme==='dark'
function renderNavigation(){
  $('#rail').innerHTML='<a class="logo" href="#resumen" aria-label="MailHerd · Resumen"><img class="light" src="'+assets+'mailherd.svg" alt=""><img class="dark" src="'+assets+'mailherd-dark.svg" alt=""></a>'+
    '<nav><div class="overline">Mi buzón</div>'+['resumen','inventario','analisis','cuentas'].map(nav).join('')+
    '<div class="overline">Organización</div>'+['reglas','simulador','suscripciones','cuarentena'].map(nav).join('')+
    '<div class="overline">Sistema</div>'+nav('actividad')+nav('configuracion')+'</nav>'+
    '<div class="end">'+nav('inicio')+'<footer>Un proyecto de<br><b>Universo Invisible</b></footer></div>'
  $('header').innerHTML='<div class="row"><button class="icon menu" aria-controls="rail" aria-label="Abrir menú" data-click="menu">'+icon('menu')+'</button><img class="phoneLogo" src="'+assets+'favicon.svg" alt="MailHerd"><label class="account"><span class="avatar">'+account+'</span>'+accounts[account]+icon('down')+select('account','Cuenta de ejemplo',accounts,account)+'</label></div>'+
    '<div class="row"><span class="demo"><i class="dot"></i> Demo local</span>'+ib('Buscar en el inventario','search','buscar')+ib(dark()?'Modo claro':'Modo oscuro','theme',dark()?'sol':'luna')+ib('Ayuda','help','ayuda')+'</div>'
}
const heading = (sub,control='')=>'<div class="between title"><div><h1>'+names[page]+'</h1><p>'+esc(sub)+'</p></div>'+control+'</div>'
const art = `<div class="art" aria-hidden="true">
<svg viewBox="0 0 460 220" preserveAspectRatio="xMaxYMax slice" fill="none" stroke="#242b46" stroke-linejoin="round" stroke-linecap="round" stroke-width="2">
 <circle cx="336" cy="142" r="103" fill="#F5D34E" stroke="none"/>
 <path d="M56 207Q141 171 237 192T470 173V240H-15Z" fill="#fffdf8" stroke="none"/>
 <path d="M106 204Q197 167 314 194Q389 213 471 163" />
 <path d="M380 74h109m-117-9h97q-2-19-20-19c-6-33-52-28-53 2q-20-3-24 17Z" fill="#FFFDF8"/>
 <path d="M-25 129C56 45 172 217 162 133C151 80 77 165 186 121Q201 114 218 91" stroke-dasharray="5 7"/>
 <g transform="translate(143 37) rotate(-17 37 23)"><rect x="4" y="5" width="72" height="46" rx="3" fill="#242b46"/><rect width="72" height="46" rx="3" fill="#ED6B61"/><path d="M2 44L28 21M70 44L45 22M1 2L36 27L71 2" /></g>
 <path d="M117 78l-19 2m25 8-13 6m86 72 3 9m-3-9-7-5m13 13 6-13M430 180l-1-12m5 11 7-10" />
 <path d="M241 18q0 15 13 15-13 0-13 15 0-15-13-15 13 0 13-15ZM417 100q0 16 12 16-12 0-12 16 0-16-12-16 12 0 12-16Z" fill="#fffdf8"/>
 <ellipse cx="288" cy="204" rx="90" ry="6" fill="#242b46" stroke="none"/>
</svg><img src="../../assets/brand/argos.svg" alt=""></div>`
const empty=(title,text,extra='')=>'<div class="empty"><img alt="" src="'+assets+'argos.svg"><h3>'+esc(title)+'</h3><p>'+esc(text)+'</p>'+extra+'</div>'
function stats(){
  const unread=rows.filter(m=>m.unread).length,protectedCount=rows.filter(m=>m.reason==='protected').length
  return '<div class="stats">'+[
    ['inventario','blue',rows.length,'Mensajes','filter:all'],['unread','yellow',unread,'Sin leer','filter:unread'],
    ['protegido','mint',protectedCount,'Protegidos','filter:protected'],['disco','lilac',amount(sum(rows)),'Volumen estimado','volume']
  ].map(([i,c,n,t,a])=>'<button class="card stat" data-click="'+a+'">'+tile(i,c)+'<span><span class="num">'+n+'</span><span class="meta">'+t+'</span></span></button>').join('')+'</div>'
}
function status(m){
  if(m.reason==='protected')return tag('Protegido','good','protegido')
  if(m.proposals.length){
    const first=m.proposals[0].action
    return tag((first==='reviewSubscription'?'Revisar':actions[first])+(m.proposals.length>1?' +'+(m.proposals.length-1):''),first==='reviewSubscription'?'warn':'info')
  }
  return tag(reasons[m.reason],m.reason==='no-match'?'':'bad')
}
function item(m,full=false){
  const [name,i,c]=sources[m.sender.split('@')[0]]
  return '<button class="item'+(full?' full':'')+'" data-click="detail:'+m.id+'">'+tile(i,c)+'<span class="grow"><b>'+(m.unread?'<span class="dot" title="Sin leer" aria-label="Sin leer"></span> ':'')+kinds[m.kind]+'</b><small>'+esc(m.sender)+' · '+day(m)+'</small></span>'+
    (full?'<span class="meta extra">'+m.id+' · '+(m.estimatedBytes===null?'Sin tamaño':amount(m.estimatedBytes))+'</span>':'')+status(m)+icon('right')+'</button>'
}
function donut(){
  let offset=0,labels='',circles=''
  for(const [key,[name,i,c]] of Object.entries(sources)){
    const n=rows.filter(m=>m.sender.startsWith(key+'@')).length
    if(!n)continue
    const part=100*n/rows.length
    circles+='<circle cx="60" cy="60" r="49" stroke="var(--'+c+')" pathLength="100" stroke-dasharray="'+(part-.85)+' 100" stroke-dashoffset="-'+offset+'"/>'
    offset+=part
    labels+='<button data-click="from:'+key+'"><span class="row"><i class="swatch '+c+'"></i>'+name+'</span><b>'+n+'</b></button>'
  }
  return '<div class="card">'+section('Por remitente',go('analisis','Analizar'))+'<div class="chart"><div class="ring"><svg viewBox="0 0 120 120" stroke-width="19" fill="none" aria-hidden="true">'+circles+'</svg><span class="num">'+rows.length+'</span><small>mensajes</small></div><div class="legend">'+labels+'</div></div><div class="note">'+new Set(rows.map(m=>m.sender)).size+' remitentes · '+new Set(rows.map(m=>m.thread)).size+' hilos</div></div>'
}
function summary(){
  const n=preview.length
  const pending=rows.filter(m=>!['no-match','simulation','protected'].includes(m.reason)).length
  return heading('Corte del 1 de marzo de 2026 · '+(state.partial?'Inventario parcial':'Inventario completo'),go('inventario','Ver inventario','btn'))+
    '<section class="hero card"><div><div class="overline">'+icon('simulador')+' Simulación de reglas</div><h2>'+n+(n===1?' propuesta':' propuestas')+' por revisar</h2><p>'+version.rules.filter(r=>!version.off.includes(r.id)).length+' reglas activas en la demo. '+(pending?'Hay avisos pendientes.':'Tu buzón sigue intacto.')+'</p>'+
    go('simulador','Revisar propuestas','btn primary')+'</div>'+art+'</section>'+stats()+
    '<div class="split"><div class="card">'+section('Propuestas de Argos',go('simulador','Ver todas'))+(preview.length?preview.slice(0,4).map(m=>item(m)).join(''):empty('Sin propuestas','Prueba otra regla para esta cuenta.',go('reglas','Editar reglas')))+'</div>'+donut()+'</div>'
}
function inventory(sim=false){
  const senders=Object.fromEntries([...new Set(rows.map(m=>m.sender))].map(s=>[s,s]))
  return heading(sim?'Versión '+version.revision+' · Solo simulación, sin cambios remotos.':(state.partial?'Parcial · 6 de 12 mensajes':'Inventario completo')+' · '+accounts[account],
    sim?go('reglas','Editar reglas','btn'):btn(state.partial?'Reanudar demo':'Vista de cobertura','coverage','refresh'))+
    (sim?'<div class="row gap" style="margin-bottom:16px">'+tag(preview.length+' propuestas','warn')+tag(rows.filter(m=>m.reason==='protected').length+' protegidos','good')+tag('0 escrituras','info')+'</div>':'')+
    '<div class="card"><div class="filters"><input type="search" id="query" aria-label="Buscar mensajes" placeholder="Buscar remitente, tipo o ID…" value="'+esc(query)+'">'+
    select('sender','Remitente',{'':'Todos los remitentes',...senders},sender)+select('filter','Resultado',types,filter)+select('order','Orden',{recent:'Más recientes',old:'Más antiguos'},order)+
    ib('Limpiar filtros','clear','refresh')+'</div><div id="results"></div></div>'
}
function results(){
  const list=rows.filter(m=>(!sender||m.sender===sender)&&
    (filter==='all'||(filter==='review'&&!['no-match','protected'].includes(m.reason))||(filter==='unread'?m.unread:filter==='other'?m.reason==='no-match':m.reason===filter))&&
    [m.id,m.sender,kinds[m.kind]].some(s=>s.toLowerCase().includes(query.trim().toLowerCase())))
    .sort((a,b)=>a.received.localeCompare(b.received)*(order==='recent'?-1:1))
  $('#results').innerHTML='<div class="note" role="status">'+list.length+' de '+rows.length+' mensajes · '+amount(sum(list))+' estimados'+
    (list.some(m=>m.estimatedBytes===null)?' · 1 tamaño desconocido':'')+'</div>'+
    (list.length?list.map(m=>item(m,true)).join(''):empty('Sin coincidencias','Cambia los filtros para volver a ver mensajes.',btn('Limpiar filtros','clear')))
}
function analysis(){
  const groups=[['Recepción',{Enero:m=>m.received.startsWith('2026-01'),Febrero:m=>m.received.startsWith('2026-02')}],
    ['Antigüedad',{'Menos de 30 días':m=>Date.parse(sample.cutoff)-Date.parse(m.received)<30*86400000,'30 días o más':m=>Date.parse(sample.cutoff)-Date.parse(m.received)>=30*86400000}]]
  return heading('Datos al 1 de marzo de 2026 · '+(state.partial?'Cobertura parcial':'Cobertura completa'),go('inventario','Explorar mensajes','btn'))+
    stats()+'<div class="grid">'+donut()+'<div class="card pad"><h2>Volumen conocido</h2><p>'+amount(sum(rows))+' estimados sobre '+rows.filter(m=>m.estimatedBytes!==null).length+' de '+rows.length+' mensajes.</p><p>Los tamaños desconocidos quedan fuera del subtotal.</p><div class="gap">'+btn('Ver desglose','volume','disco')+'</div></div>'+
    groups.map(([name,group])=>'<div class="card pad"><h2>'+name+'</h2>'+Object.entries(group).map(([label,fn])=>{
      const list=rows.filter(fn)
      return '<div class="between gap"><b>'+label+'</b><small>'+list.length+' mensajes · '+amount(sum(list))+'</small></div><div class="meter"><div style="width:'+100*list.length/rows.length+'%"></div></div>'
    }).join('')+'</div>').join('')+'</div>'
}
function accountsView(){
  return heading('Dos buzones ficticios. Elige uno para explorar sus datos.')+'<div class="grid">'+Object.entries(accounts).map(([id,name])=>{
    const current=id===account
    const n=sample.fixture.filter(m=>m.account===id).length
    return '<div class="card pad"><div class="between"><div class="row" style="margin:0"><span class="avatar">'+id+'</span><h2>'+name+'</h2></div>'+tag(current?'Seleccionada':'Demo',current?'good':'')+'</div><p>'+n+' mensajes de ejemplo · '+(stores[id].partial?'Recorrido parcial':'Recorrido completo')+'</p>'+
      '<div class="row">'+(current?go('inventario','Ver inventario','btn'):btn('Usar esta cuenta','account:'+id,'cuentas','btn primary'))+
      btn('Capacidades','caps:'+id,'reglas')+'</div></div>'
  }).join('')+'</div><div class="card pad gap"><h2>Probar una interrupción</h2><p>Alterna entre seis y doce mensajes de Personal. Cada vista vuelve a calcular las propuestas con los datos disponibles.</p><div class="row">'+btn(stores.A.partial?'Completar Personal':'Interrumpir tras el primer lote','partial','refresh')+'</div></div>'
}
const fields={kind:'Tipo',sender:'Remitente',domain:'Dominio',label:'Etiqueta',ageDays:'Edad en días',estimatedBytes:'Tamaño estimado en bytes',unread:'Sin leer',starred:'Destacado',listHeader:'Cabecera de lista'}
function expression(e){
  if(e.all||e.any)return '('+(e.all||e.any).map(expression).join(e.all?' y ':' o ')+')'
  if(e.not?.field==='unread')return e.not.eq?'Leído':'Sin leer'
  if(e.not)return 'no ('+expression(e.not)+')'
  const op=Object.keys(e).find(k=>k!=='field')
  const v=e[op]
  const label=e.field==='kind'&&Object.hasOwn(kinds,v)?kinds[v]:v===true?'sí':v===false?'no':v
  return fields[e.field]+' '+({eq:'=',has:'incluye',gte:'≥',lt:'<'})[op]+' '+label
}
function rules(){
  return heading('Versión '+version.revision+' · Los cambios solo afectan a '+accounts[account]+'.',btn('Nueva regla','new','plus','btn primary'))+
    '<div class="between" style="margin-bottom:16px">'+btn('Historial de versiones','history','actividad')+go('simulador','Simular reglas','btn')+'</div><div class="stack">'+
    version.rules.map((r,i)=>{
      const off=version.off.includes(r.id)
      return '<article class="card pad"><div class="between"><h2>'+esc(ruleTitle(r))+'</h2>'+tag(actions[r.action]+(r.target?' · '+r.target:''),r.action==='protect'?'good':'info')+'</div>'+
        '<p>'+esc(expression(r.when))+'</p>'+(r.except?'<p>Excepto si '+esc(expression(r.except))+'</p>':'')+
        '<div class="between gap"><label class="check"><input type="checkbox" data-toggle="'+i+'" '+(!off?'checked':'')+'>'+(off?'Pausada':'Activa en la demo')+'</label>'+btn('Editar JSON','edit:'+i,'editar','plain')+'</div></article>'
    }).join('')+'</div>'
}
function subscriptions(){
  const list=rows.filter(m=>m.listHeader)
  return heading('Boletines identificados por su cabecera de lista.')+'<section class="card">'+(list.length?list.map(m=>item(m,true)).join('')+
    '<div class="pad"><p>Revisión local. No se visita ningún enlace ni se tramitan bajas.</p><div class="row">'+btn(state.seen?'Marcar como pendiente':'Marcar como revisado','seen','check')+tag(state.seen?'Revisado':'Pendiente',state.seen?'good':'warn')+'</div></div>':empty('Sin boletines','No hay marcadores de lista en este inventario.'))+'</section>'
}
function quarantine(){
  const list=sample.fixture.filter(m=>m.account===account&&state.held.includes(m.id))
  return heading('Ensayo local de recuperación · Los mensajes originales siguen en el inventario.')+
    '<section class="card">'+(list.length?list.map(m=>'<div class="between pad"><b>'+m.id+' · '+kinds[m.kind]+'</b>'+btn('Restaurar','restore:'+m.id,'refresh')+'</div>').join(''):
      empty('Cuarentena vacía','Prueba a apartar y restaurar una copia de ejemplo. No se mueve ningún correo.',btn('Añadir ejemplo','hold','plus','btn primary')))+'</section>'
}
function config(){
  return heading('Preferencias de esta sesión local.')+'<div class="grid"><section class="card pad"><h2>Apariencia</h2><p>Color de la interfaz y del logotipo.</p><div class="row">'+btn(dark()?'Usar modo claro':'Usar modo oscuro','theme',dark()?'sol':'luna')+'</div></section>'+
    '<section class="card pad"><h2>Privacidad y seguridad</h2><p>Datos ficticios en memoria. No hay credenciales, llamadas a proveedores ni envío de telemetría.</p><div class="row">'+tag('Solo lectura','good','protegido')+tag('Sin conexión','info')+'</div></section>'+
    '<section class="card pad"><h2>Agentes e IA</h2><p>Sin herramientas externas en este prototipo. Las reglas se evalúan en tu navegador.</p><div class="row">'+tag('Desactivados')+'</div></section>'+
    '<section class="card pad"><h2>Reiniciar la demo</h2><p>Restablece reglas, actividad y ejemplos de ambas cuentas. Recargar la página también restablece los datos.</p><div class="row">'+btn('Restablecer','reset','refresh')+'</div></section></div>'
}
const pages={resumen:summary,inventario:inventory,simulador:()=>inventory(true),cuentas:accountsView,reglas:rules,analisis:analysis,suscripciones:subscriptions,cuarentena:quarantine,configuracion:config,
  actividad:()=>heading('Registro de la sesión de '+accounts[account]+' · Más reciente primero.')+'<div class="card">'+state.events.map((e,i)=>'<div class="item">'+tile('actividad','blue')+'<span class="grow">'+esc(e)+'</span><small>#'+(state.events.length-i)+'</small></div>').join('')+'</div>',
  inicio:()=>'<section class="card hero"><div><div class="overline">Bienvenida</div><h1>Tu correo. Tus reglas.</h1><p>Argos te acompaña en una visita con datos inventados. Todo se queda en esta pestaña.</p>'+go('resumen','Explorar mi buzón','btn primary')+'</div>'+art+'</section><div class="grid">'+
    [['cuentas','Elige una cuenta','Compara dos inventarios sin conectar un buzón.'],['inventario','Explora los mensajes','Filtra por remitente y descubre qué se protege.'],['reglas','Prueba una regla','Cambia sus condiciones y recupera versiones.'],['simulador','Revisa propuestas','Abre un mensaje para comprobar cada condición.']].map(([k,t,d])=>'<section class="card pad"><h2>'+t+'</h2><p>'+d+'</p><div class="row">'+go(k,names[k])+'</div></section>').join('')+'</div>'
}
function render(){
  compute()
  renderNavigation()
  document.title=names[page]+' · MailHerd'
  $('#content').innerHTML=pages[page]()
  if($('#results'))results()
}
function route(){
  const key=location.hash.slice(1)
  if(key==='content'&&page)return $('#content').focus()
  page=Object.hasOwn(pages,key)?key:'resumen'
  resetFilters()
  if(page==='simulador')filter='review'
  if(previous){filter=previous.filter;sender=previous.sender||'';previous=null}
  closeMenu()
  $('dialog').close()
  render()
  window.scrollTo(0,0)
  $('#content').focus({preventScroll:true})
}
const dialog=$('dialog')
function modal(title,content){
  dialog.innerHTML='<div class="section between"><h2 id="modalTitle">'+esc(title)+'</h2>'+ib('Cerrar','close','close')+'</div><div class="pad">'+content+'</div>'
  if(!dialog.open)dialog.showModal()
  dialog.scrollTop=0
}
function detail(id){
  const m=rows.find(m=>m.id===id)
  const truth=v=>v===null?'Desconocido':v?'Sí':'No'
  const stateText={ready:'Disponible en la demo',unsupported:'Sin escritura remota',denied:'Denegado',unknown:'Desconocido',temporary:'En espera'}
  const traces=m.trace.map(t=>{
    const rule=version.rules.find(r=>r.id===t.rule)
    const leaves=t.checks.map(test=>{
      const expr=test.path.split('.').reduce((value,k)=>value[k],rule)
      const negated=test.path.endsWith('.not')
      const label=expression(negated?{not:expr}:expr)
      const result=negated&&test.result!==null?!test.result:test.result
      return '<li>'+(test.path.startsWith('except')?'Excepción · ':'')+esc(label)+' · '+truth(result)+'</li>'
    }).join('')
    return '<details '+(t.applies||t.applies===null?'open':'')+'><summary>'+esc(ruleTitle(rule))+' · '+(t.applies===true?'Coincide':t.applies===false?'No coincide':'Sin confirmar')+'</summary><p>'+esc(expression(rule.when))+'</p><ul>'+leaves+'</ul><p>Condición global · '+truth(t.match)+(rule.except?' / Excepción · '+truth(t.except):'')+'</p></details>'
  }).join('')
  modal(kinds[m.kind]+' · '+m.id,'<div class="between">'+status(m)+tag(m.unread?'Sin leer':'Leído')+'</div><p>'+esc(m.sender)+' · '+day(m)+' 2026 · Hilo '+m.thread+'</p><p>Tamaño · '+size(m)+'</p>'+
    '<h3 class="gap">Resultado de la simulación</h3>'+
    (m.proposals.length?m.proposals.map(p=>'<p><b>'+esc(actions[p.action]+(p.target?' · '+p.target:''))+'</b> · '+stateText[p.status]+'</p>').join(''):
      '<p>'+({protected:'La protección tiene prioridad sobre cualquier otra coincidencia.','no-match':'Ninguna de las reglas activas se aplica.',conflict:'Hay acciones de ubicación incompatibles. Revisa las reglas.'}[m.reason]||'Faltan datos para resolver esta decisión.')+'</p>')+
    '<p class="meta">No se ejecutará ninguna acción. El tipo es una anotación de prueba.</p><h3 class="gap">Reglas evaluadas · v'+version.revision+'</h3>'+traces+
    '<div class="row">'+go('reglas','Gestionar reglas','btn')+'</div>')
}
function saveVersion(rules,off,why){
  const revision=version.revision+1
  state.versions.push({revision,rules,off})
  log(why+' · v'+revision)
  dialog.close()
  render()
  notify('Versión '+revision+' guardada en la demo')
}
function editor(index){
  const initial=index===-1?{id:'regla-'+(version.revision+1),when:{field:'kind',eq:'offer'},action:'classify',target:'Compras'}:version.rules[index]
  const single=index===-1
  modal(single?'Crear regla':'Editar regla', '<p>Se guardará una nueva versión de '+accounts[account]+' para simulaciones locales. Usa solo datos ficticios.</p>'+
    (single?'<div class="grid gap"><label class="labels">Tipo de mensaje'+select('kind','Tipo',kinds,'offer')+'</label><label class="labels">Propuesta'+select('action','Acción',actions,'classify')+'</label></div><p class="meta">Los selectores actualizan el JSON. Puedes editarlo antes de guardar.</p>':'')+
    '<label class="labels gap">Regla JSON<textarea spellcheck="false" id="json">'+esc(JSON.stringify(initial,null,2))+'</textarea></label><p class="error" role="alert"></p>'+
    '<div class="row">'+btn('Guardar versión','save','check','btn primary')+btn('Cancelar','close')+'</div>')
  const json=$('#json')
  if(single){
    const sync=()=>{
      const action=$('#action').value
      const r={id:initial.id,when:{field:'kind',eq:$('#kind').value},action}
      if(['classify','move','label'].includes(action))r.target='Compras'
      json.value=JSON.stringify(r,null,2)
    }
    $('#kind').onchange=$('#action').onchange=sync
  }
  $('[data-click="save"]').onclick=()=>{
    try{
      if(json.value.length>20000)throw Error()
      const rule=JSON.parse(json.value)
      const rules=version.rules.slice()
      if(single)rules.push(rule)
      else rules[index]=rule
      engine.validate({schema:1,revision:version.revision+1,rules})
      const off=single?version.off:version.off.map(id=>id===initial.id?rule.id:id)
      saveVersion(rules,off,'Regla guardada · '+rule.id)
    }catch{
      $('dialog .error').textContent='Revisa el JSON, el ID único, los operadores y el destino. Solo clasificar, etiquetar y mover requieren target.'
    }
  }
}
function changeAccount(id){
  account=id
  resetFilters()
  if(page==='simulador')filter='review'
  render()
  notify('Cuenta · '+accounts[id])
}
function closeMenu(){
  document.body.classList.remove('open')
  $('#body').inert=false
}
function command(cmd){
  const [key,id]=cmd.split(':')
  switch(key){
    case 'menu':document.body.classList.add('open');$('#body').inert=true;$('#rail a').focus();break
    case 'closeMenu':closeMenu();$('.menu').focus();break
    case 'close':dialog.close();break
    case 'theme':document.documentElement.dataset.theme=dark()?'light':'dark';render();$('[data-click="theme"]').focus();break
    case 'help':modal('Explorar MailHerd','<p>Elige Personal o Trabajo. Abre una fila para ver por qué coincide con una regla. Los datos se reinician al recargar.</p><p>En Reglas, crea una protección para el tipo Oferta y revisa cómo cambia la propuesta de m02.</p><div class="row">'+go('inicio','Ver bienvenida','btn')+go('reglas','Probar una regla','btn primary')+'</div>');break
    case 'account':changeAccount(id);break
    case 'search':
      if(page==='inventario') {resetFilters();render();$('#query').focus()}
      else {window.addEventListener('hashchange',()=>$('#query')?.focus(),{once:true});setPage('inventario')}
      break
    case 'clear':resetFilters();render();$('#query').focus();break
    case 'from':case 'filter':
      previous=key==='from'?{filter:'all',sender:id+'@example.org'}:{filter:id}
      setPage('inventario');break
    case 'detail':detail(id);break
    case 'volume':modal('Volumen estimado','<p>'+amount(sum(rows))+' estimados. Tamaño desconocido en '+rows.filter(m=>m.estimatedBytes==null).length+' de '+rows.length+' mensajes.</p><div class="row">'+go('analisis','Ver análisis','btn')+'</div>');break
    case 'caps':modal('Capacidades · '+accounts[id],'<p>Perfil de prueba sin acceso a buzones reales.</p>'+['Consultar informe','Consultar inventario sintético','Simular reglas','Revisar suscripciones','Modificar mensajes remotos'].map((t,i)=>'<div class="between gap">'+t+tag(i===4?'No compatible':'Disponible',i===4?'bad':'good')+'</div>').join(''));break
    case 'coverage':
      modal('Cobertura del inventario','<p>'+scope.length+' mensajes de '+accounts[account]+'. '+(state.partial?'El segundo lote está pendiente.':'Todas las páginas ficticias están disponibles.')+'</p><div class="row">'+(account==='A'?btn(state.partial?'Reanudar demo':'Simular interrupción','partial','refresh'):'')+go('cuentas','Ver cuentas','btn')+'</div>')
      break
    case 'partial':
      dialog.close()
      account='A'
      stores.A.partial=!stores.A.partial
      stores.A.events.unshift(stores.A.partial?'Inventario interrumpido · 6 de 12 mensajes':'Inventario reanudado · 12 de 12 mensajes')
      resetFilters();render();notify(state.events[0]);break
    case 'new':editor(-1);break
    case 'edit':editor(Number(id));break
    case 'history':
      modal('Historial de reglas',state.versions.slice().reverse().map(v=>'<div class="between gap"><b>v'+v.revision+' · '+(v.rules.length-v.off.length)+' activas</b>'+(v===version?tag('Actual','good'):btn('Restaurar copia','version:'+v.revision))+'</div>').join(''));break
    case 'version':{
      const v=state.versions.find(v=>v.revision===Number(id))
      saveVersion(v.rules,v.off,'Copia de versión '+id);break
    }
    case 'seen':state.seen=!state.seen;log(state.seen?'Boletín revisado':'Boletín pendiente');render();break
    case 'hold':{
      const m=rows.find(m=>m.id==='m09'&&m.reason==='simulation')||rows.find(m=>m.reason==='no-match')||rows.find(m=>m.reason==='simulation')
      if(!m||['protected','protection-unknown','conflict','location-unknown','incomplete'].includes(m.reason))return notify('No hay un ejemplo disponible sin protección.')
      if(!state.held.includes(m.id)){state.held.push(m.id);log('Copia de práctica apartada · '+m.id)}
      render();break
    }
    case 'restore':state.held=state.held.filter(k=>k!==id);log('Copia de práctica restaurada · '+id);render();notify('Copia restaurada en la demo');break
    case 'reset':modal('Reiniciar la demo','<p>Se perderán las versiones y los cambios de práctica de ambas cuentas.</p><div class="row">'+btn('Reiniciar','confirmReset','refresh','btn primary')+btn('Cancelar','close')+'</div>');break
    case 'confirmReset':dialog.close();stores={A:fresh(),B:fresh()};account='A';document.documentElement.dataset.theme='light';setPage('resumen');break
  }
}
document.addEventListener('click',e=>{
  const button=e.target.closest('[data-click]')
  if(button)command(button.dataset.click)
  const link=e.target.closest('a[href^="#"]')
  if(link&&link.getAttribute('href')!=='#content'){
    dialog.close()
    closeMenu()
    if(location.hash===link.hash)route()
  }
})
document.addEventListener('input',e=>{if(e.target.id==='query'){query=e.target.value;results()}})
document.addEventListener('change',e=>{
  const el=e.target
  if(el.id==='account'){changeAccount(el.value);$('#account').focus()}
  if(['sender','filter','order'].includes(el.id)){
    sender=$('#sender').value;filter=$('#filter').value;order=$('#order').value;results()
  }
  if(el.hasAttribute('data-toggle')){
    const i=el.dataset.toggle,id=version.rules[i].id
    const off=el.checked?version.off.filter(k=>k!==id):version.off.concat(id)
    saveVersion(version.rules,off,(el.checked?'Activada':'Pausada')+' · '+id)
    document.querySelectorAll('[data-toggle]')[i].focus()
  }
})
window.addEventListener('keydown',e=>{if(e.key==='Escape'&&document.body.classList.contains('open'))command('closeMenu')})
window.addEventListener('hashchange',route)
window.addEventListener('resize',()=>{if(innerWidth>990)closeMenu()})
route()
