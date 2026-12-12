'use strict';
const $ = id => document.getElementById(id);
const esc = value => String(value ?? '—').replace(/[&<>"']/g, c =>
  ({'&':'&amp;', '<':'&lt;', '>':'&gt;', '"':'&quot;', "'":'&#39;'})[c]);
const icon = name => '<svg aria-hidden="true"><use href="#'+name+'"/></svg>';
const code = v => '<code>'+esc(v)+'</code>';
const time = t => new Date(t).toLocaleTimeString('ru-RU');
const state = (text, tone='') => '<span class="state '+tone+'">'+esc(text)+'</span>';
const admin = '/admin/v1/';
const titles = {overview:'Обзор шлюза',nodes:'Узлы',models:'Модели',keys:'Ключи доступа',requests:'Журнал запросов'};
const states = {ready:'Готов',cold:'Холодный',unavailable:'Недоступен',unknown:'Неизвестно',draining:'Выводится'};
const short = k => k.length>18 ? k.slice(0,8)+'…'+k.slice(-6) : k;
const total = u => u.complete ? u.prompt_tokens + u.completion_tokens : null;
const keyName = k => snapshot.stand ? (k.id==='lab'?'Только lab':'Все узлы') : k.tenant+' · '+short(k.id);
const nodeState = n => state(states[n.state]||'Неизвестно',n.state==='ready'?'ok':'warn');
const outcome = r => state(r.code ?? 'Обрыв',r.outcome==='ok'?'ok':r.code===200?'warn':'bad');
const keyCount = () => snapshot.keys.length+(snapshot.more_keys?'+':'');
let snapshot, token='', refreshing=false, page='overview', generation=0, planSequence=0;
let query='', filter='', selectedModel='', selectedKey='', lastLimit;

async function api(url, body, revision) {
  const headers={'X-Zato-Console':'1'};
  if(revision!==undefined) headers['If-Match']='"'+revision+'"';
  if(token) headers.Authorization='Bearer '+token;
  if(body) headers['Content-Type']='application/json';
  const response=await fetch(url,{headers,method:body?'POST':'GET',
    body:body?JSON.stringify(body):undefined, cache:'no-store', credentials:'omit',
    signal:AbortSignal.timeout(6000), redirect:'error'});
  if(!response.ok) throw new Error(String(response.status));
  return response.json();
}

function connection(message,tone='') {
  $('connection').textContent=message;
  $('connection').className=tone;
}
function notice(message='') {
  $('error').textContent=message;
  $('error').hidden=!message;
}
function logout(message='') {
  token=''; snapshot=null; generation++;
  document.body.classList.add('locked');
  selectedKey=selectedModel=filter=query='';
  lastLimit=undefined;
  $('modal').close();
  $('view').replaceChildren(); $('detail').replaceChildren();
  $('environment').textContent=$('updated').textContent=$('revision').textContent='';
  document.querySelector('.config').hidden=$('logout').hidden=$('workspace').hidden=true;
  $('login').hidden=false;
  $('token').value='';
  connection('Вход');
  notice();
  $('toast').hidden=true;
  loginError(message);
  setVisibility(false);
  $('token').focus();
}

async function refresh(force=false) {
  if(refreshing&&!force) return;
  if(refreshing) generation++;
  refreshing=true;
  const version=generation;
  $('refresh').disabled=true;
  try {
    const next=await api(admin+'console');
    if(version!==generation) return;
    const changed=!snapshot||JSON.stringify(next)!==JSON.stringify(snapshot);
    snapshot=next;
    document.body.classList.remove('locked');
    connection('В сети','ok');
    $('environment').textContent=next.stand?'Локальный стенд':'Admin API';
    $('updated').textContent='Обновлено в '+time(Date.now());
    $('revision').innerHTML='r'+Number(next.config.revision)+' · '+esc(next.config.digest.slice(0,8))+icon('next');
    document.querySelector('.config').hidden=$('workspace').hidden=false;
    $('logout').hidden=!!next.stand;
    $('login').hidden=true;
    $('test').disabled=!next.keys.length||!next.models.length;
    notice();
    if(force||changed) render();
  } catch(e) {
    if(version!==generation) return;
    if(e.message==='401') return logout(token?'Ключ оператора недействителен.':'');
    if(!snapshot)return logout('Шлюз не отвечает. Повторите вход.');
    connection('Нет связи','bad');
    $('test').disabled=true;
    notice('Не удалось обновить данные шлюза. Повторите подключение.');
  } finally {
    if(version===generation || !snapshot){
      refreshing=false;
      $('refresh').disabled=false;
    }
  }
}

function titleLink(section) {
  return '<div class="sectionHead"><h2>'+(section==='requests'?'Последние запросы':'Узлы')+
    '</h2><a href="#'+section+'">Показать все'+icon('next')+'</a></div>';
}
function summary() {
  const ready=snapshot.nodes.filter(n=>n.state==='ready').length;
  const data=[
    ['nodes','server','Узлы в сети',ready+' <small>/ '+snapshot.nodes.length+'</small>'],
    ['models','box','Модели',snapshot.models.length],
    ['keys','key','Активные ключи',keyCount()],
    ['requests','pulse','В работе',snapshot.nodes.reduce((sum,n)=>sum+n.inflight,0)]
  ];
  return '<div class="stats">'+data.map(([section,i,title,n])=>
    '<a class="stat" href="#'+section+'"><span>'+icon(i)+title+'</span><strong>'+n+'</strong></a>'
  ).join('')+'</div>';
}

const columns={
  nodes:['Узел','Провайдер','Статус','Группа','В работе'],
  models:['Модель','Псевдонимы','Ревизия','Узлы'],
  keys:['Доступ','Провайдеры','Клиент','Лимит','Истекает'],
  requests:['Время','Модель','Узел','Задержка','Токены','Статус']
};
const narrow={nodes:[0,2,4], models:[0,1,3],keys:[0,1,3],requests:[0,1,5]};
function cells(section,item) {
  switch(section) {
    case 'nodes': return ['<span class="row">'+icon('server')+code(item.id)+'</span>',
      code(item.provider),nodeState(item),code(item.capacity_group),item.inflight];
    case 'models': return [code(item.id),code(item.aliases.join(', ')||'—'),
      code(item.revision),new Set(item.offers.map(o=>o.node)).size];
    case 'keys': return [esc(keyName(item)),code(item.policy.providers.join(', ')),esc(item.tenant),
      item.policy.max_inflight,item.expires?esc(new Date(item.expires*1000).toLocaleString('ru-RU')):'Бессрочно'];
    case 'requests': return [code(time(item.at)),code(item.model),code(item.node),
      code(item.ms+' мс'),code(total(item.usage)),outcome(item)];
  }
}

function table(section,limit) {
  let records=snapshot[section].map((item,i)=>({item,i}));
  if(section==='requests' && page==='requests'){
    records=records.filter(({item:r})=>(!filter||r.node===filter) &&
      [r.id,r.model,r.resolved,r.node,r.code,r.outcome].join(' ').toLowerCase().includes(query.toLowerCase()));
  }
  if(!records.length) {
    const text=section==='requests' ? (snapshot.requests.length?'Совпадений нет':
      'Здесь появятся завершённые запросы Chat с момента запуска шлюза.') :
      section==='keys'?'Действующих ключей пока нет.':'Нет опубликованных данных.';
    return '<div class="empty sheet">'+icon('list')+'<p>'+text+'</p></div>';
  }
  const css=i=>narrow[section].includes(i)?'':' class="wide"';
  const header=columns[section].map((label,i)=>'<th'+css(i)+'>'+label+'</th>').join('');
  const body=records.slice(0,limit).map(({item,i})=>{
    const row=cells(section,item).map((cell,index)=>'<td'+css(index)+'>'+cell+'</td>').join('');
    return '<tr data-section="'+section+'" data-index="'+i+'">'+row+
      '<td><button class="more" aria-label="Подробнее · '+esc(item.id)+'">'+icon('next')+'</button></td></tr>';
  }).join('');
  return '<div class="sheet"><table><thead><tr>'+header+'<th aria-label="Подробности"></th></tr></thead><tbody>'+body+'</tbody></table></div>';
}

function options(items,selected) {
  return items.map(([id,label])=>'<option value="'+esc(id)+'"'+(id===selected?' selected':'')+'>'+esc(label)+'</option>').join('');
}
function render() {
  if(!snapshot)return;
  configureActions();
  const sub={
    overview:snapshot.stand?'Тестовый шлюз работает локально. Ответы моделей имитируются.':'Состояние узлов и активной конфигурации',
    models:'Опубликованные модели Chat и их псевдонимы',
    keys:snapshot.more_keys?'Последние 100 активных ключей':'Активные ключи данных и их ограничения',
    nodes:'Состояние приложений и текущая нагрузка',
    requests:'Последние 50 завершённых вызовов Chat. Содержимое сообщений не хранится.'
  };
  document.querySelectorAll('nav a').forEach(el=>{
    if(el.hash==='#'+page) el.setAttribute('aria-current','page');
    else el.removeAttribute('aria-current');
  });
  $('pageTitle').textContent=titles[page]; $('subtitle').textContent=sub[page];
  document.title='ZATO · '+titles[page];
  if(page==='overview') {
    $('view').innerHTML=summary()+titleLink('nodes')+table('nodes',5)+titleLink('requests')+table('requests',6);
  } else if(page==='requests'){
    if(!$('search')){
      const nodes=snapshot.nodes.map(n=>[n.id,n.id]);
      $('view').innerHTML='<div class="filter"><input type="search" id="search" aria-label="Поиск по запросам" placeholder="Поиск по модели, ID или статусу">'+
        '<select id="filter" aria-label="Фильтр по узлу">'+options([['','Все узлы'],...nodes],filter)+'</select></div><div id="results"></div>';
      $('search').value=query;
      $('search').oninput=e=>{query=e.target.value.trim();render()};
      $('filter').onchange=e=>{filter=e.target.value;render()};
    }
    $('results').innerHTML=table('requests');
  } else $('view').innerHTML=table(page);
}

function show(title,html,glyph='list') {
  planSequence++;
  $('formIcon').innerHTML=icon(glyph);
  $('modalTitle').textContent=title;
  $('detail').innerHTML=html;
  if(!$('modal').open)$('modal').showModal();
  $('modal').scrollTop=0;
  const first=$('detail').querySelector('[autofocus]');
  (first||$('dismiss')).focus({preventScroll:true});
}
function details(label,fields) {
  const entries=fields.map(([name,value])=>'<div><dt>'+esc(name)+'</dt><dd>'+esc(value)+'</dd></div>');
  show(label,'<dl>'+entries.join('')+'</dl>');
}
function inspect(section,v) {
  if(section==='nodes'){
    const models=snapshot.models.filter(m=>m.offers.some(o=>o.node===v.id));
    details(v.id,[['Провайдер',v.provider],['Статус',states[v.state]],['Группа',v.capacity_group],
      ['Проверка',v.probe_age==null?'Нет данных':v.probe_age+' с назад'],
      ['В работе',v.inflight],['Модели',models.map(m=>m.id).join(', ')||'—']]);
  }else if(section==='models'){
    details(v.id,[['Ревизия',v.revision],['Псевдонимы',v.aliases.join(', ')||'—'],
      ...v.offers.map(o=>[o.node,o.features.includes('sse')?'JSON и SSE':'JSON'])]);
  }else if(section==='keys'){
    const p=v.policy;
    details(keyName(v),[['ID',v.id],['Клиент',v.tenant],['Модели',p.models.join(', ')],
      ['Провайдеры',p.providers.join(', ')],['Операции',p.operations.join(', ')],
      ['Частная сеть',p.private_only?'Обязательна':'По выбору'],['Параллельных',p.max_inflight],
      ['Резервный узел',p.allow_fallbacks?'Разрешён':'Запрещён']]);
  }else{
    details('Запрос · '+time(v.at),[['ID',v.id],['Модель',v.model],['Версия',v.resolved],
      ['Узел',v.node],['HTTP',v.code],['Результат',v.outcome],['Попыток',v.attempts],
      ['Задержка',v.ms+' мс'],['Входные токены',v.usage.prompt_tokens],
      ['Выходные токены',v.usage.completion_tokens],['Конфигурация','r'+v.revision]]);
  }
  if(!snapshot.stand)detailActions(section,v);
}

function navigate() {
  const hash=location.hash.slice(1);
  page=Object.hasOwn(titles,hash)?hash:'overview';
  if(!$('dismiss').disabled)$('modal').close();
  render();
  window.scrollTo(0,0);
}
$('view').onclick=e=>{
  const tr=e.target.closest('tr[data-section]');
  if(tr) inspect(tr.dataset.section,snapshot[tr.dataset.section][Number(tr.dataset.index)]);
};
$('revision').onclick=()=>{
  details('Конфигурация',[['Ревизия','r'+snapshot.config.revision],['SHA-256',snapshot.config.digest]]);
  if(!snapshot.stand)detailActions('config',snapshot.config);
};
$('refresh').onclick=()=>refresh(true);
$('logout').onclick=()=>logout();
$('theme').onclick=()=>{
  const root=document.documentElement;
  root.classList.add('swapping');
  const light=root.classList.toggle('light');
  $('theme').setAttribute('aria-label',light?'Тёмная тема':'Светлая тема');
  void root.offsetWidth;
  requestAnimationFrame(()=>root.classList.remove('swapping'));
};
$('dismiss').onclick=()=>$('modal').close();
$('modal').oncancel=e=>{if($('dismiss').disabled)e.preventDefault()};
$('modal').onclose=()=>{
  if($('modal').open)return;
  planSequence++;
  $('detail').replaceChildren();
};
$('modal').onclick=e=>{
  if(e.target!==$('modal') || $('dismiss').disabled || $('secret'))return;
  const box=e.target.getBoundingClientRect();
  if(e.clientX<box.left||e.clientX>box.right||e.clientY<box.top||e.clientY>box.bottom)$('modal').close();
};
window.addEventListener('hashchange',navigate);
setInterval(()=>{
  if(!document.hidden && snapshot && !$('modal').open) refresh();
},10000);

function testRoute() {
  const keys=snapshot.keys.map(k=>[k.id,keyName(k)]);
  const models=snapshot.models.flatMap(m=>[...m.aliases,m.id]).map(id=>[id,id]);
  lastLimit??=Math.min(96,snapshot.models[0].offers[0]?.tokens?.[1]||16);
  show('Проверка маршрута',
    '<label>Модель<select id="model">'+options(models,selectedModel)+'</select></label>'+
    '<div class="fields"><label>Ключ доступа<select id="grant">'+options(keys,selectedKey)+'</select></label>'+
    stepper('limit','Лимит токенов',lastLimit,1000000)+'</div>'+
    '<div role="status" id="plan"></div><div class="actions"><p id="result">Предпросмотр не отправляет запрос модели.</p>'+
    (snapshot.stand?'<button class="primary" id="run" disabled>Отправить тест</button>':
      '<button class="secondary" id="toChat" disabled>'+icon('chat')+'Открыть чат</button>')+'</div>','route');
  const run=$('run'), plan=$('plan'), result=$('result');
  const controls=[$('model'),$('grant'),$('limit')];
  let payload;
  async function preview() {
    const sequence=++planSequence;
    if(run)run.disabled=true;
    if($('toChat'))$('toChat').disabled=true;
    if(!$('limit').checkValidity()){
      plan.textContent='Укажите целое число от 1 до 1 000 000.';
      return;
    }
    selectedKey=$('grant').value; selectedModel=$('model').value;
    lastLimit=$('limit').valueAsNumber;
    const chat={model:selectedModel,max_tokens:lastLimit,messages:[{role:'user',content:'Local test'}]};
    payload={key_id:selectedKey,model:selectedModel,operation:'llm.chat',profile:'openai.chat.v1',
      parameters:{messages:null,max_tokens:lastLimit},features:[],
      input_bytes:new TextEncoder().encode(JSON.stringify(chat)).length};
    result.textContent='Предпросмотр не отправляет запрос модели.';
    plan.textContent='Проверяем доступ…';
    try {
      const data=await api(admin+'route-preview',payload);
      if(sequence!==planSequence)return;
      const model=snapshot.models.find(m=>m.id===selectedModel||m.aliases.includes(selectedModel));
      const reasons={provider_policy:'Закрыт ключом',not_ready:'Не готов',group_capacity:'Группа занята',
        capacity:'Нет мест',parameter_value:'Лимит вне диапазона',parameters:'Параметр не поддержан',
        privacy_chain:'Ограничение приватности',input_size:'Слишком большой запрос'};
      const rows=model.offers.map(o=>{
        const reject=data.rejected.find(item=>item.offering===o.id);
        const description=reject?state(reasons[reject.reason]||reject.reason,'warn'):
          data.selected===o.id?state('Выбран','ok'):state('Доступен');
        return '<div class="row">'+code(o.node)+description+'</div>';
      });
      plan.innerHTML='<h3>Решение шлюза</h3>'+rows.join('');
      if(!data.selected)result.textContent='Нет подходящих узлов.';
      if(run)run.disabled=!data.selected;
      if($('toChat'))$('toChat').disabled=!data.selected;
    } catch(e) {
      if(sequence!==planSequence)return;
      plan.textContent=e.message==='404'?'Модель или ключ недоступны.':'Не удалось проверить маршрут.';
      if(e.message==='401')logout('Ключ оператора недействителен.');
    }
  }
  for(const control of controls)control.oninput=preview;
  if($('toChat'))$('toChat').onclick=()=>openChat('',selectedModel,lastLimit,selectedKey);
  if(run)run.onclick=async()=>{
    run.disabled=true;
    controls.forEach(el=>el.disabled=true);
    result.textContent='Выполняется запрос Chat…';
    try{
      const answer=await api('/run',payload);
      result.textContent='HTTP '+answer.code+' · запрос '+answer.id.slice(0,8);
      await refresh(true);
    }catch{
      result.textContent='Не удалось подтвердить результат. Проверьте журнал.';
    }finally{
      controls.forEach(el=>el.disabled=false);
      run.disabled=false;
    }
  };
  preview();
}
$('test').onclick=testRoute;
