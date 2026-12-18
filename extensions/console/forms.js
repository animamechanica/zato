'use strict';

// A file or a pasted bootstrap result stays in this tab only.
function secretFrom(raw) {
  const value=raw.trim();
  if(!value.startsWith('{'))return value;
  try {
    const data=JSON.parse(value);
    return typeof data.secret==='string'?data.secret.trim():'';
  }catch{return ''}
}
function loginError(message='') {
  $('loginError').textContent=message;
  $('loginError').hidden=!message;
  $('token').setAttribute('aria-invalid',String(!!message));
}
function setVisibility(visible) {
  $('token').type=visible?'text':'password';
  $('reveal').setAttribute('aria-label',visible?'Скрыть ключ':'Показать ключ');
  $('reveal').setAttribute('aria-pressed',String(visible));
}
$('host').textContent=location.host;
$('reveal').onclick=()=>setVisibility($('token').type==='password');
$('token').oninput=()=>loginError();
$('login').onsubmit=async e=>{
  e.preventDefault();
  const submit=e.target.querySelector('[type=submit]');
  if(submit.disabled)return;
  const key=secretFrom($('token').value);
  if(!operatorPattern.test(key)){
    loginError('Нужен ключ оператора с префиксом op_.');
    $('token').focus();
    return;
  }
  submit.disabled=$('pickFile').disabled=true;
  submit.setAttribute('aria-busy','true');
  loginError();
  token=key;
  $('token').value='';
  setVisibility(false);
  await refresh(true);
  submit.disabled=$('pickFile').disabled=false;
  submit.removeAttribute('aria-busy');
};
async function readKey(file) {
  if(!file || $('login').hidden)return;
  try {
    if(file.size>4096)throw new Error();
    const key=secretFrom(await file.text());
    if(!operatorPattern.test(key))throw new Error();
    if($('login').hidden)return;
    $('token').value=key;
    $('login').requestSubmit();
  }catch{loginError('Выберите файл ключа оператора, созданный командой bootstrap.')}
}
$('pickFile').onclick=()=>$('operatorFile').click();
$('operatorFile').onchange=e=>{
  readKey(e.target.files[0]);
  e.target.value='';
};
$('pickFile').ondragover=e=>{e.preventDefault();e.currentTarget.classList.add('drag')};
$('pickFile').ondragleave=e=>e.currentTarget.classList.remove('drag');
$('pickFile').ondrop=e=>{
  e.preventDefault();
  e.currentTarget.classList.remove('drag');
  readKey(e.dataTransfer.files[0]);
};

let toastTimeout;
function toast(message) {
  clearTimeout(toastTimeout);
  $('toast').textContent=message;
  $('toast').hidden=false;
  toastTimeout=setTimeout(()=>{$('toast').hidden=true},3600);
}
function configureActions() {
  const button=$('action');
  $('clients').hidden=!!snapshot.stand||page!=='keys';
  $('clients').onclick=()=>directory();
  $('logging').hidden=!!snapshot.stand||!['analytics','requests'].includes(page);
  $('logging').onclick=loggingForm;
  button.hidden=!!snapshot.stand;
  if(snapshot.stand)return;
  if(page==='analytics'){
    $('test').hidden=true;
    button.innerHTML=icon('reload')+'Сбросить фильтры';
    button.onclick=()=>{
      resetAnalytics();
      const tenant=document.querySelector('[data-group="tenant"]');
      if(tenant?.getAttribute('aria-pressed')==='false')tenant.click();
      else renderAnalytics();
    };
    return;
  }
  $('test').className='ui-button secondary';
  $('test').hidden=!chatKeys().length||!chatModels().length;
  const modes=Object.keys(textOperations).filter(op=>snapshot.keys.some(k=>k.policy.operations.includes(op))&&
    snapshot.models.some(m=>m.offers.some(o=>o.operation===op)));
  const action=page==='nodes'||!snapshot.models.length
    ?['plus','Подключить узел',()=>packageForm()]
    :page==='keys'||!modes.length
      ?['plus','Новый клиент',()=>issueKey()]
      :['chat',modes.length===1&&modes[0]==='llm.chat'?'Открыть чат':'Запрос к модели',()=>openChat('','',undefined,'',modes)];
  button.innerHTML=icon(action[0])+action[1];
  button.onclick=action[2];
}
function loggingForm() {
  const cfg=snapshot.logging;
  const title='Журнал запросов';
  if(!cfg?.available){
    show(title,'<p class="feedback" role="alert">Хранилище статистики недоступно. Проверьте права на файл истории и свободное место.</p>','settings');
    return;
  }
  const toggle=(id,label,hint,checked,disabled=false)=>
    '<label class="switchRow"><input type="checkbox" role="switch" id="'+id+'"'+
    (checked?' checked':'')+(disabled?' disabled':'')+'><span>'+label+'<small>'+hint+'</small></span></label>';
  const counters=cfg.destination?'<div class="inset"><span>Получатель</span>'+code(cfg.destination)+
    '<small>С запуска шлюза · отправлено '+number(cfg.sent)+' · потеряно '+number(cfg.dropped)+
    ' · ошибок отправки '+number(cfg.failed_batches)+'</small></div>':'';
  form(title,'settings',
    '<div class="inset"><strong>Последние 50 запросов</strong><small>В памяти до 24 часов. Статистика по клиентам, ключам, узлам и моделям хранится отдельно 2 года.</small></div>'+
    toggle('logLocal','Сохранять на диске','До 50 записей за сутки. При отключении шлюз удалит их с диска.',cfg.local)+
    toggle('logOtel','Отправлять в OpenTelemetry',cfg.destination?
      'Только новые записи. Получатель увидит ID запроса, клиента и ключа, маршрут, статус и метрики.':
      'Задайте адрес коллектора в ZATO_OTLP_LOGS_ENDPOINT при запуске шлюза.',cfg.otel,!cfg.destination)+
    counters+(cfg.stderr?'<p class="warn">При запуске шлюза отдельно включён вывод событий в stderr.</p>':''),
    'Сохранить',async()=>{
      await api(admin+'logging',{local:$('logLocal').checked,otel:$('logOtel').checked},cfg.revision);
      await complete('Настройки журнала сохранены');
    },{note:'Без текстов, файлов, IP и секретов.'});
}
function detailActions(section,item) {
  if(section==='requests')requestTools(item);
  if(section==='keys'&&item.enabled!==false)connectionCard(item);
  if(section==='nodes'){
    $('detail').insertAdjacentHTML('beforeend',discoveryButton(item));
    if(item.discovery)$('openInventory').onclick=()=>inventory(item);
    modelChecks(item);
  }
  if(section==='models'){
    const ops=new Set(item.offers.filter(isApp).map(o=>o.operation));
    for(const op of ops){
      const button=document.createElement('button');
      button.type='button';
      button.className='ui-button secondary';
      if(!item.offers.some(isText)&&!$('manage'))button.id='manage';
      button.innerHTML=icon(appTypes[op].glyph)+appTypes[op].label;
      button.onclick=()=>openAppForm(item,op);
      $('detail').append(button);
    }
    if(!item.offers.some(isText))return;
  }
  const actions={
    models:['chat',item.offers?.every(isChat)?'Открыть чат':'Запрос к модели',()=>openChat('',item.id)],
    keys:['stop','Отозвать ключ',()=>revoke(item)],
    nodes:['pencil','Изменить узел',()=>editNode(item)],
    config:['settings','Сменить конфигурацию',()=>packageForm()]
  };
  if(!actions[section])return;
  const [glyph,label,open]=actions[section];
  const button=document.createElement('button');
  button.type='button';
  button.id='manage';
  button.className=glyph==='stop'?'secondary bad':'secondary';
  button.innerHTML=icon(glyph)+label;
  button.onclick=open;
  $('detail').append(button);
}
function stepper(id,label,value,max,min=1) {
  return '<div class="formGroup numeric"><label for="'+id+'">'+label+'</label>'+
    '<div class="number"><input type="number" id="'+id+'" min="'+min+'" max="'+max+'" required value="'+value+'">'+
    '<button type="button" data-step="-1" aria-label="Уменьшить">'+icon('minus')+'</button>'+
    '<button type="button" data-step="1" aria-label="Увеличить">'+icon('plus')+'</button></div></div>';
}
$('detail').onclick=e=>{
  const button=e.target.closest('button[data-step]');
  if(!button)return;
  const input=button.parentElement.querySelector('input');
  if(input.disabled)return;
  input.stepUp(Number(button.dataset.step));
  input.dispatchEvent(new Event('input',{bubbles:true}));
};
function feedback(message,input) {
  const el=$('feedback');
  el.textContent=message;
  el.hidden=!message;
  if(input){
    input.setAttribute('aria-invalid','true');
    input.focus();
  }
  if(message)el.scrollIntoView({block:'nearest'});
}
function form(title,glyph,body,submit,handler,{danger=false,note=''}={}) {
  show(title,'<form id="edit" autocomplete="off">'+body+
    '<p class="feedback" id="feedback" role="alert" hidden></p>'+
    '<div class="footer">'+(note?'<p>'+note+'</p>':'')+
    '<button type="button" id="cancel" class="secondary">Отмена</button>'+
    '<button class="'+(danger?'danger':'primary')+'" id="submit" type="submit">'+submit+'</button></div></form>',glyph);
  const edit=$('edit');
  $('cancel').onclick=()=>$('modal').close();
  edit.oninput=e=>{
    e.target.removeAttribute('aria-invalid');
    feedback('');
  };
  edit.onsubmit=async e=>{
    e.preventDefault();
    if($('dismiss').disabled)return;
    const button=$('submit');
    button.setAttribute('aria-busy','true');
    const active=[...edit.elements].filter(el=>!el.disabled&&el.tagName!=='FIELDSET'&&el.id!=='abortChat');
    $('dismiss').disabled=true;
    feedback('');
    try {
      const result=handler(e.submitter);
      active.forEach(el=>el.disabled=true);
      await result;
    } catch(error) {
      if(!edit.isConnected)return;
      if(error.message==='409')return feedback('Изменилось пространство векторов. Используйте новое имя модели и псевдоним.');
      if(error.message==='412')return complete('Конфигурация изменилась. Проверьте её заново.');
      feedback(({400:'Проверьте значения полей и доступные модели.',404:'Объект больше недоступен. Обновите список.'})[error.message]||
        'Шлюз не подтвердил операцию. Обновите данные перед повтором.');
    } finally {
      button.removeAttribute('aria-busy');
      active.forEach(el=>el.disabled=false);
      $('dismiss').disabled=false;
    }
  };
}
async function complete(message) {
  await refresh(true);
  $('modal').close();
  if(snapshot)toast(message);
}
function choices(title,name,items) {
  return '<fieldset><legend>'+title+'</legend><div class="pickList">'+
    items.map(([id,note],i)=>'<label><input type="checkbox" name="'+name+'" value="'+esc(id)+'"'+
      (i===0?' checked':'')+'>'+code(id)+'<small>'+esc(note)+'</small></label>').join('')+
    '</div></fieldset>';
}
function directory(initial=''){
  show('Клиенты и ключи',
    '<label>Поиск по клиенту или ID ключа<input class="ui-control" type="search" id="directorySearch" maxlength="128" autofocus></label>'+
    '<p role="status" id="directoryStatus"></p><div id="directoryItems"></div>'+
    '<div class="footer"><button id="prevClients" class="secondary">Назад</button>'+
    '<button id="nextClients" class="secondary">Далее</button></div>','key');
  const input=$('directorySearch'),list=$('directoryItems');
  let offset=0, seq=0, timer;
  input.value=initial;
  async function load(){
    const id=++seq;
    $('prevClients').disabled=$('nextClients').disabled=true;
    $('directoryStatus').textContent='Ищем…';
    list.replaceChildren();
    try{
      const data=await api(admin+'tenants/search',{search:input.value.trim(),offset});
      if(!input.isConnected||id!==seq)return;
      const rows=data.items;
      $('directoryStatus').textContent=rows.length?'Записи '+(offset+1)+'–'+(offset+rows.length)+
        ' · без истёкших и отозванных ключей':'Ничего не найдено';
      $('prevClients').disabled=!offset;
      $('nextClients').disabled=!data.more;
      rows.forEach((item,i)=>{
        if(item.tenant!==rows[i-1]?.tenant){
          const section=document.createElement('section');
          section.className='inset';
          section.innerHTML='<div class="detailAction">'+code(item.tenant)+
            (item.enabled?'':state('Приостановлен','warn'))+'</div>'+
            '<div class="ui-row">'+(item.enabled?'<button class="ui-button secondary sm" data-add>Ещё ключ</button>':'')+
            '<button class="ui-button secondary sm" data-access>'+(item.enabled?'Приостановить':'Возобновить')+'</button></div>';
          if(item.enabled)section.querySelector('[data-add]').onclick=()=>issueKey(item.tenant);
          section.querySelector('[data-access]').onclick=()=>accessForm(item);
          list.append(section);
        }
        const row=document.createElement(item.id?'button':'p');
        row.className='directoryKey';
        if(item.id){
          row.innerHTML=code(item.id)+icon('next');
          row.onclick=()=>inspect('keys',item);
        }else row.textContent='Действующих ключей нет';
        list.lastElementChild.append(row);
      });
    }catch{
      if(input.isConnected&&id===seq)$('directoryStatus').textContent='Поиск недоступен. Повторите запрос.';
    }
  }
  input.oninput=()=>{
    seq++; offset=0; clearTimeout(timer);
    list.replaceChildren();
    $('prevClients').disabled=$('nextClients').disabled=true;
    timer=setTimeout(()=>{if(input.isConnected)load()},180);
  };
  $('prevClients').onclick=()=>{offset-=25;load()};
  $('nextClients').onclick=()=>{offset+=25;load()};
  load();
}
function accessForm(item){
  const label=item.enabled?'Приостановить':'Возобновить';
  form(label+' доступ','key','<p>Клиент '+code(item.tenant)+'</p><p>'+
    (item.enabled?'Все ключи клиента перестанут принимать новые запросы. Открытые потоки продолжат работу.':
    'Снова заработают все действующие ключи. Отозванные и истёкшие останутся недействительными.')+
    '</p>'+reasonField('Например, по просьбе клиента'),label,async()=>{
      const reason=$('reason').value.trim();
      if(!reason)return feedback('Укажите причину.',$('reason'));
      await api(admin+'tenants/access',{tenant:item.tenant,enabled:!item.enabled,reason});
      await complete(item.enabled?'Доступ приостановлен':'Доступ возобновлён');
    },{danger:item.enabled});
}
function issueKey(existing='') {
  const models=snapshot.models;
  const external=new Set(models.flatMap(m=>m.offers.filter(o=>o.external).map(o=>o.provider)));
  const operations=[...new Set(models.flatMap(m=>m.offers.map(o=>o.operation)))];
  const providers=[...new Set(models.flatMap(m=>m.offers.map(o=>o.provider)))];
  const nodes=p=>[...new Set(models.flatMap(m=>m.offers.filter(o=>o.provider===p).map(o=>o.node)))];
  form(existing?'Дополнительный ключ':'Новый клиент','key',
    '<label>Клиент<input autofocus required id="tenant" maxlength="128" pattern="[A-Za-z0-9._\\-]+" placeholder="Например, demo-agent" spellcheck="false">'+
    '<small>'+(existing?'Новый ключ получит доступ к заданиям этого клиента в пределах своих прав.':
      'Для дополнительного ключа выберите «Клиенты и ключи».')+'</small></label>'+
    '<button type="button" class="secondary" id="findClient" hidden>Открыть найденного клиента</button>'+
    '<div class="fields"><label>Срок действия<select id="expiry">'+
    options([['weekend','До конца воскресенья'],['1','24 часа'],['7','7 дней'],['30','30 дней'],['90','90 дней'],['0','Бессрочно']],'30')+'</select></label>'+
    stepper('parallel','Параллельность',1,65535)+'</div>'+
    '<p role="status" id="weekend" hidden></p>'+
    choices('Модели','models',models.map(m=>[m.id,(m.offers.every(o=>o.external)?'Внешняя · ':'')+m.aliases.join(', ')]))+
    (operations.length>1?choices('Операции','operations',operations.map(op=>
      [op,models.filter(m=>m.offers.some(o=>o.operation===op)).map(m=>m.id).join(', ')])):'')+
    choices('Провайдеры','providers',providers.map(p=>[p,(external.has(p)?'Внешний · ':'')+nodes(p).join(', ')]))+
    (external.size?'<label class="switchRow" id="externalRow" hidden><input type="checkbox" role="switch" id="externalAccess">'+
      '<span>Внешняя обработка<small>Выбранные внешние провайдеры смогут получать содержимое запросов и IP клиента.</small></span></label>':'')+
    '<label class="switchRow"><input type="checkbox" role="switch" id="fallback">'+
    '<span>Резервный маршрут<small>Разрешить клиенту другой узел при сбое.</small></span></label>',
    'Выдать ключ',async()=>{
      const values=new FormData($('edit'));
      const ids=values.getAll('models'), allowed=values.getAll('providers');
      const ops=operations.length>1?values.getAll('operations'):operations;
      if(!ops.length)return feedback('Выберите операцию.');
      if(!ids.length||!allowed.length)return feedback('Выберите модель и провайдера.');
      const chosen=models.filter(m=>ids.includes(m.id));
      const eligible=o=>allowed.includes(o.provider)&&ops.includes(o.operation);
      if(chosen.some(m=>!m.offers.some(eligible))||
        ops.some(op=>!chosen.some(m=>m.offers.some(o=>o.operation===op&&eligible(o)))))
        return feedback('Проверьте сочетание моделей, операций и провайдеров.');
      const outside=allowed.some(p=>external.has(p));
      if(outside&&!$('externalAccess')?.checked)return feedback('Подтвердите внешнюю обработку или снимите выбор внешнего провайдера.');
      const weekend=$('expiry').value==='weekend';
      if(weekend&&(outside||ids.length!==1||allowed.length!==1||ops.length!==1||ops[0]!=='llm.chat'||
          $('parallel').valueAsNumber!==1||$('fallback').checked||
          !chosen[0].offers.some(o=>eligible(o)&&o.processing_chain_private)))
        return feedback('Для пропуска выберите одну частную модель Chat, одного провайдера, одно место и отключите резерв.');
      const days=Number($('expiry').value);
      const tenant=$('tenant').value;
      const expires=weekend?weekendEnd:days?Math.floor(Date.now()/1000)+days*86400:null;
      const policy={operations:ops,models:ids,providers:allowed,private_only:!outside,
        allow_fallbacks:$('fallback').checked,max_inflight:$('parallel').valueAsNumber};
      let key;
      try{
        key=await api(admin+'keys',{tenant_id:tenant,new_tenant:!existing,expires_at:expires,policy});
      }catch(error){
        if(error.message!=='412'||existing)throw error;
        $('findClient').hidden=false;
        $('findClient').onclick=()=>directory(tenant);
        return feedback('Такой клиент уже есть. Его дополнительные ключи могут видеть общие задания.',$('tenant'));
      }
      selectedKey=key.key_id;
      savedKey(tenant,key,chosen.find(m=>m.offers.some(o=>(isText(o)||isApp(o))&&eligible(o)))?.id,ops,allowed);
      connectionCard({policy,expires,tenant,id:key.key_id,limits:key.limits},true);
      refresh(true);
    },{note:external.size?'По умолчанию только частная сеть':(operations.length===1?operations[0]+' · ':'')+'Только частная сеть'});
  const monday=new Date();
  monday.setDate(monday.getDate()+7-(monday.getDay()+6)%7);
  monday.setHours(0,0,0,0);
  const weekendEnd=Math.floor(monday.getTime()/1000);
  function updatePass(){
    $('weekend').hidden=$('expiry').value!=='weekend';
    $('weekend').textContent=($('tenant').value||'Укажите клиента')+' · один частный Chat, одно место, без резерва. До '+
      monday.toLocaleString('ru-RU',{timeZoneName:'short'});
  }
  if(existing){$('tenant').value=existing;$('tenant').readOnly=true}
  $('tenant').oninput=()=>{$('findClient').hidden=true;updatePass()};
  $('expiry').onchange=()=>{
    updatePass();
    if($('weekend').hidden)return;
    $('parallel').value='1';
    $('fallback').checked=false;
    const chat=models.flatMap(m=>m.offers).find(o=>isChat(o)&&!o.external&&o.processing_chain_private);
    for(const field of $('edit').querySelectorAll('[name=models],[name=providers],[name=operations]')){
      field.checked=!!chat && field.value===({providers:chat.provider,operations:'llm.chat',
        models:models.find(m=>m.offers.includes(chat)).id})[field.name];
    }
    $('edit').querySelector('[name=providers]')?.dispatchEvent(new Event('change'));
  };
  if(external.size){
    const changed=()=>{
      $('externalAccess').checked=false;
      $('externalRow').hidden=!new FormData($('edit')).getAll('providers').some(p=>external.has(p));
    };
    $('edit').querySelectorAll('[name=providers]').forEach(field=>field.onchange=changed);
    changed();
  }
}
function savedKey(tenant,key,model,ops,providers) {
  show('Ключ выдан','<p>Сохраните ключ для '+code(tenant)+'. После закрытия окна увидеть его снова нельзя.</p>'+
    '<label>Ключ доступа<textarea id="secret" readonly spellcheck="false"></textarea></label>'+
    '<div class="detailAction"><button class="secondary" id="copyKey">'+icon('copy')+'Скопировать</button>'+
    '<button class="secondary" id="saveKey">'+icon('file')+'Скачать .key</button></div>'+
    '<div class="footer"><button id="finish" class="secondary">Готово</button>'+
    '<button class="primary" id="tryKey">'+icon('chat')+'Открыть чат</button></div>','check');
  $('secret').value=key.secret;
  const copy=$('copyKey');
  copy.onclick=async()=>{
    try {
      await navigator.clipboard.writeText(key.secret);
      copy.innerHTML=icon('check')+'Скопировано';
    }catch{
      $('secret')?.select();
      copy.textContent='Выделено для копирования';
    }
  };
  $('saveKey').onclick=()=>{
    const link=document.createElement('a');
    link.href=URL.createObjectURL(new Blob([key.secret+'\n'],{type:'text/plain'}));
    link.download=tenant+'.key';
    link.click();
    setTimeout(()=>URL.revokeObjectURL(link.href),1000);
  };
  $('finish').onclick=()=>$('modal').close();
  $('tryKey').hidden=!model;
  if(model&&!ops.includes('llm.chat'))$('tryKey').innerHTML=icon('chat')+'Проверить ключ';
  $('tryKey').onclick=()=>{
    const item=snapshot.models.find(m=>m.id===model);
    const offers=item.offers.filter(o=>ops.includes(o.operation)&&providers.includes(o.provider));
    if(offers.some(isText))openChat(key.secret,model,undefined,'',ops);
    else openAppForm({...item,offers},offers.find(isApp).operation,key.secret);
  };
}
function reasonField(placeholder) {
  return '<label>Причина изменения<input id="reason" required maxlength="512" placeholder="'+placeholder+'">'+
    '<small>Запишется в аудит. Не указывайте секреты.</small></label>';
}
function readReason() {
  const reason=$('reason').value.trim();
  if(reason && new TextEncoder().encode(reason).length<=512)return reason;
  feedback('Укажите причину длиной до 512 байт.',$('reason'));
}
function revoke(item) {
  form('Отозвать ключ','stop','<div class="inset"><h3>'+esc(item.tenant)+'</h3>'+code(item.id)+'</div>'+
    '<p>Клиент потеряет доступ по этому ключу. Отменить отзыв нельзя.</p>'+
    '<label class="switchRow"><input type="checkbox" role="switch" id="stopStreams">'+
    '<span>Закрыть открытые потоки · '+snapshot.streams.filter(s=>s.key_id===item.id).length+
    '<small>Без отметки потоки продолжатся. Остановка вычислений на узле не подтверждается.</small></span></label>'+
    reasonField('Например, плановая ротация'),'Отозвать ключ',async()=>{
      const reason=readReason();
      if(!reason)return;
      const stopped=$('stopStreams').checked;
      const res=await api(admin+'keys/'+encodeURIComponent(item.id)+'/revoke',{reason,stop_streams:stopped});
      await complete('Ключ отозван'+(stopped?' · сигнал отправлен потокам: '+res.streams_signalled:''));
    },{danger:true});
  $('reason').focus();
}

async function editNode(item) {
  const url=admin+'deployments/'+encodeURIComponent(item.id)+'/settings';
  const revision=snapshot.config.revision;
  show('Изменить узел','<p id="loadingNode" role="status">Загружаем настройки…</p>','pencil');
  const loading=$('loadingNode');
  let info;
  try {
    info=await api(url);
  }catch{
    loading.textContent='Не удалось получить настройки. Обновите список узлов.';
    return;
  }
  if(!loading.isConnected||!$('modal').open)return;
  if(info.revision!==revision||!snapshot.nodes.includes(item))
    return complete('Конфигурация изменилась. Откройте настройки заново.');
  const chat=info.offerings.some(o=>['llm.chat','llm.responses'].includes(o.operation));
  const models=[...new Set(info.offerings.map(o=>o.upstream_model))];
  const wasOff=item.state==='draining';
  const bindings=[
    ['Приложение',info.app],['Доступ',info.auth_mode==='file'?'Ключ на шлюзе':'Без ключа'],
    ['Модели',models.join(', ')],['Группа',item.capacity_group]
  ].map(([label,value])=>'<div><dt>'+label+'</dt><dd>'+esc(value)+'</dd></div>').join('');
  form('Изменить узел','pencil',
    '<div class="inset nodeInfo"><div class="detailAction"><h3>'+esc(item.id)+'</h3>'+
    state(item.external?'Внешний':'Частный',item.external?'warn':'ok')+'</div>'+
    code(info.base_url)+'<details><summary>Подключение и модели</summary><dl>'+bindings+'</dl>'+
    '<button type="button" class="secondary" id="changePackage">'+icon('settings')+'Сменить пакет</button></details>'+discoveryButton(item)+'</div>'+
    '<label>Название в консоли<input id="nodeName" maxlength="80" placeholder="'+esc(item.id)+'" value="'+esc(item.name)+'"></label>'+
    '<div class="formGroup"><div class="'+(chat?'fields':'formGroup')+'">'+
    stepper('nodeLimit','Параллельность',item.max_inflight,item.max_allowed)+
    (chat?stepper('nodeTimeout','Таймаут, с',item.timeout_secs,30):'')+'</div>'+
    '<p class="help">Лимит группы — '+item.max_allowed+'.'+(chat?' Таймаут до заголовков Chat и Responses — от 1 до 30 с.':'')+'</p></div>'+
    '<label class="switchRow"><input type="checkbox" role="switch" id="nodeEnabled"'+(wasOff?'':' checked')+'>'+
    '<span>Принимать новые запросы<small>Текущие потоки завершатся в обычном режиме.</small></span></label>'+
    '<p class="warn" id="drainWarning" hidden></p>'+
    reasonField('Например, плановое обслуживание'),'Сохранить',async()=>{
      const reason=readReason();
      if(!reason)return;
      const draining=!$('nodeEnabled').checked;
      const values={name:$('nodeName').value.trim(),max_inflight:$('nodeLimit').valueAsNumber,
        timeout_secs:chat?$('nodeTimeout').valueAsNumber:item.timeout_secs,draining,reason};
      await api(url,values,revision);
      await complete(draining&&!wasOff?'Узел выведен из работы':'Настройки узла сохранены');
    });
  const active=$('nodeEnabled');
  active.onchange=()=>{
    const warn=$('drainWarning');
    warn.hidden=active.checked||wasOff;
    if(warn.hidden)return;
    const ready=new Set(snapshot.nodes.filter(n=>n.id!==item.id&&n.state==='ready').map(n=>n.id));
    const affected=snapshot.models.filter(m=>m.offers.some(o=>o.node===item.id&&
      !m.offers.some(other=>other.operation===o.operation&&ready.has(other.node))));
    warn.textContent=affected.length?'Без готового узла останутся маршруты для '+affected.map(m=>m.aliases.join(', ')||m.id).join(', ')+'.':
      'Клиенты с привязкой к этому узлу потеряют доступ.';
  };
  if(item.max_allowed===1)$('nodeLimit').parentElement.querySelectorAll('input,button').forEach(el=>el.disabled=true);
  $('changePackage').onclick=()=>packageForm();
  if(item.discovery)$('openInventory').onclick=()=>inventory(item);
}

function packageForm() {
  const {revision,digest:current}=snapshot.config;
  form('Узлы и маршруты','settings',
    '<p>Выберите пакет с настройками узлов, моделей и маршрутов. Перед применением вы увидите изменения.</p>'+
    '<label>Пакет на шлюзе<select id="package" autofocus></select></label>'+
    '<label>SHA-256 пакета<textarea id="digest" required maxlength="66" spellcheck="false" rows="2" placeholder="Вставьте 64 символа из zato validate"></textarea>'+
    '<small id="packageHint">Ищем пакеты в каталоге staged…</small></label>',
    'Проверить пакет',async()=>{
      const digest=$('digest').value.trim().toLowerCase();
      if(!/^[a-f0-9]{64}$/.test(digest))return feedback('Введите 64 шестнадцатеричных символа.',$('digest'));
      const validation=await api(admin+'config/validate',{digest});
      if(validation.errors?.includes('embedding_space_conflict'))
        return feedback('Изменилось пространство векторов. Используйте новое имя модели и псевдоним.',$('digest'));
      if(!validation.valid)return feedback('Пакет не найден или не прошёл проверку. Проверьте каталог staged, сертификаты и разрешённые адреса.',$('digest'));
      const next=await api(admin+'console/inspect',{digest});
      reviewPackage(revision,digest,next);
    });
  const field=$('digest'), select=$('package'), hint=$('packageHint');
  const items=[['','Ввести SHA-256 вручную'],[current,'Текущий · r'+revision+' · '+short(current)]];
  select.innerHTML=options(items,'');
  select.onchange=()=>{
    field.value=select.value;
    field.removeAttribute('aria-invalid');
    if(!field.value)field.focus();
    feedback('');
  };
  field.oninput=()=>select.value=items.some(([id])=>id===field.value)?field.value:'';
  api(admin+'console/packages').then(({base,staged,previous})=>{
    if(!select.isConnected)return;
    if(previous&&previous!==current)items.push([previous,'Предыдущий · '+short(previous)]);
    if(base&&base!==current&&base!==previous)items.push([base,'Исходный · '+short(base)]);
    for(const id of staged)if(id!==base&&id!==current&&id!==previous)items.push([id,'Подготовлен · '+short(id)]);
    select.innerHTML=options(items,field.value);
    hint.textContent=items.length>2?'Сверьте SHA-256 с результатом zato validate.':
      'Новых пакетов нет. Поместите проверенный пакет в staged под именем его SHA-256.';
  }).catch(()=>{hint.textContent='Список недоступен. Вставьте SHA-256 вручную.'});
}
function reviewPackage(revision,digest,next) {
  const eligible=chatKeys().flatMap(k=>snapshot.models.filter(m=>k.policy.models.includes(m.id)&&m.offers.some(isChat)).map(m=>[k,m]));
  const prev=snapshot.nodes;
  const impact=next.impact;
  const settings=n=>[n.name||n.id,'мест '+n.max_inflight,'таймаут '+n.timeout_secs+' с'].join(' · ');
  const rows=next.nodes.map(n=>{
    const before=prev.find(x=>x.id===n.id);
    const status=!before?state('Новый','ok'):impact.resets.includes(n.id)?state('Сброс настроек','warn'):
      next.state.drained.includes(n.id)?state('Останется отключён','warn'):state('Остаётся');
    return '<div class="detailAction">'+code(n.id+' · '+n.provider+(n.external?' · внешний':''))+status+'</div>'+
      '<p>'+(before&&settings(before)!==settings(n)?esc(settings(before))+' → ':'')+esc(settings(n))+'</p>';
  });
  for(const n of prev.filter(x=>!next.nodes.some(y=>x.id===y.id)))
    rows.push('<div class="detailAction">'+code(n.id)+state('Отключится','warn')+'</div>');
  const previous=new Map(snapshot.models.flatMap(m=>m.aliases.map(a=>[a,m.id])));
  const routes=Object.entries(next.aliases).map(([k,v])=>{
    const old=previous.get(k);
    previous.delete(k);
    return '<div class="detailAction">'+code(k)+icon('arrow')+code(v)+
      (old&&v!==old?'<small class="warn">Было · '+esc(old)+'</small>':'')+'</div>';
  });
  for(const k of previous.keys())routes.push('<div class="detailAction">'+code(k)+state('Удалится','warn')+'</div>');
  const right=r=>esc([r.model,...r.aliases,r.operation,r.provider,
    r.private?'частная обработка':'внешняя обработка'].join(' · '));
  const changes=impact.changes.map(c=>'<details class="metricDetails"><summary>'+
    esc(c.tenant+' · '+short(c.key)+(c.enabled?'':' · приостановлен'))+
    ' · +'+c.added.length+' / −'+c.removed.length+'</summary>'+code(c.key)+
    c.added.map(r=>'<p class="warn">Добавится · '+right(r)+'</p>').join('')+
    c.removed.map(r=>'<p>Исчезнет · '+right(r)+'</p>').join('')+'</details>').join('');
  form('Применить конфигурацию','settings',
    '<div class="detailAction">'+state('Пакет проверен','ok')+code('r'+revision+' → '+short(digest))+'</div>'+
    (next.model_changes?.length?'<div class="inset"><h3>Изменения моделей</h3>'+next.model_changes.map(m=>
      '<div>'+state(m.previous?'Новая ревизия':'Новая модель','warn')+'</div>'+code(m.id)+
      (m.dimensions?'<small>Вектор · '+Number(m.dimensions)+' значений</small>':'')+
      (m.previous?'<small>Было · '+esc(m.previous)+'</small>':'')+
      (m.revision!==m.id?'<small>Ревизия · '+esc(m.revision)+'</small>':'')).join('')+'</div>':'')+
    '<div class="inset"><h3>Узлы</h3>'+rows.join('')+'</div>'+
    (next.nodes.some(n=>n.external)?'<p class="warn">В пакете есть внешний провайдер. Проверьте маршруты и права ключей.</p>':'')+
    (routes.length?'<div class="inset"><h3>Маршруты</h3>'+routes.join('')+'</div>':'')+
    (eligible.length?'<div class="inset"><label>Репетиция Chat<select id="trial">'+
      options(eligible.map(([k,m],i)=>[String(i),keyName(k)+' · '+(m.aliases[0]||m.id)]),'0')+
      '</select></label><button type="button" class="secondary" id="rehearse">Сравнить 20 примеров</button>'+
      '<p id="trialResult" role="status">Без сетевых вызовов модели и временных ограничений узлов.</p></div>':'')+
    '<div class="inset"><h3>Права доступа</h3>'+(changes||'<p>Без изменений</p>')+'</div>'+
    (impact.jobs.length?'<details class="metricDetails"><summary>Недоступные задания · '+impact.jobs.length+
      '</summary>'+impact.jobs.map(j=>'<p>'+esc(j.tenant)+' · '+code(j.id)+'</p>').join('')+'</details>':'')+
    (impact.resets.length?'<p class="warn">Настройки и блокировка сбросятся для узлов '+esc(impact.resets.join(', '))+'.</p>':'')+
    (prev.some(n=>n.discovery?.mode==='auto'&&next.state.discovery?.[n.id]==='notify')?'<p class="warn">После отката автоматическая замена будет приостановлена. Изменения появятся в списке узлов.</p>':'')+
    '<p>Открытые потоки продолжат работу на прежней ревизии.</p>'+
    (impact.required?'<label class="switchRow"><input type="checkbox" required id="acceptChanges">'+
      '<span>Подтверждаю перечисленные изменения доступа и настроек</span></label>':''),
    'Применить',async()=>{
      const result=await api(admin+'config/activate',{digest,confirmation:impact.confirmation},revision);
      await complete('Активна конфигурация r'+result.revision);
    });
  if(!eligible.length)return;
  const trial=$('trial'), output=$('trialResult'), button=$('rehearse');
  trial.onchange=()=>output.textContent='';
  button.onclick=async()=>{
    button.disabled=trial.disabled=true;
    const [key,model]=eligible[Number(trial.value)];
    const cases=[64,1024,4096,16384,65536].flatMap(input_bytes=>[false,true].flatMap(stream=>
      [1,16].map(max_tokens=>({key_id:key.id,model:model.aliases[0]||model.id,operation:'llm.chat',
        profile:'openai.chat.v1',parameters:{messages:null,max_tokens,...(stream?{stream}: {})},
        features:stream?['sse']:[],input_bytes}))));
    output.textContent='Сравнение…';
    try{
      const data=await api(admin+'rehearse',{digest,cases});
      if(data.revision!==revision)throw Error();
      const changes=data.cases.flatMap((c,i)=>{
        const test=cases[i], newRoutes=c.new_external_providers;
        if(!c.lost&&!newRoutes.length&&c.before.selected===c.after.selected)return [];
        return [test.input_bytes+' Б · '+(test.features.length?'SSE':'JSON')+' · '+test.parameters.max_tokens+
          ' ток. · '+(c.before.selected||'—')+' → '+(c.after.selected||'—')+
          (newRoutes.length?' · внешние '+newRoutes.join(', '):'')];
      });
      output.innerHTML='Было доступно '+data.cases.filter(c=>c.before.selected).length+'/20 · станет '+
        data.cases.filter(c=>c.after.selected).length+'/20 · потеряно '+data.cases.filter(c=>c.lost).length+
        changes.map(line=>'<br>'+esc(line)).join('');
    }catch{output.textContent='Сравнение недоступно. Проверьте ревизию, ключ и лимиты.'}
    finally{button.disabled=trial.disabled=false}
  };
}
function dataKeyField(expectedKey='') {
  return '<label for="dataKey">Ключ доступа<span class="password">'+icon('key')+
    '<input required id="dataKey" type="password" placeholder="zk_…" autocomplete="off">'+
    '<button class="square" id="pickData" type="button" aria-label="Выбрать файл ключа">'+icon('file')+'</button></span>'+
    '<small>'+(expectedKey?'Используйте ключ из проверки маршрута · '+esc(short(expectedKey)):
      'Нужен ключ клиента. Ключ оператора не подходит.')+'</small></label>'+
    '<input id="dataFile" type="file" hidden accept=".key,.json">';
}
function setupDataKey(key) {
  $('dataKey').value=key;
  $('pickData').onclick=()=>$('dataFile').click();
  $('dataFile').onchange=async e=>{
    const file=e.target.files[0], input=$('dataKey');
    e.target.value='';
    if(!file)return;
    try {
      if(file.size>4096)throw new Error();
      const secret=secretFrom(await file.text());
      if(!secret.startsWith('zk_'))throw new Error();
      input.value=secret;
      input.dispatchEvent(new Event('input',{bubbles:true}));
    }catch{if(input.isConnected)feedback('Выберите файл ключа клиента.',input)}
  };
}
function openChat(key='',model='',limit,expectedKey='',allowed=Object.keys(textOperations)) {
  const catalog=snapshot.models.filter(m=>m.offers.some(isText));
  const routes=routesFor();
  const find=id=>routes.get(id)?.model;
  const modes=Object.keys(textOperations).filter(op=>allowed.includes(op)&&catalog.some(m=>m.offers.some(o=>o.operation===op)));
  const startMode=modes.find(op=>find(model)?.offers.some(o=>o.operation===op))||modes[0];
  const title=modes.length>1?'Запрос к модели':startMode==='llm.chat'?'Чат с моделью':textOperations[startMode][0];
  const endpoint='http://'+location.hostname+':'+Number(snapshot.data_port)+'/v1';
  form(title,'chat',
    dataKeyField(expectedKey)+
    '<label'+(modes.length===1?' hidden':'')+'>Тип запроса<select id="apiMode">'+
      options(modes.map(op=>[op,textOperations[op][0]]),startMode)+'</select></label>'+
    '<label>Модель<select id="chatModel"></select><small id="modelHint" hidden></small></label>'+
    '<div class="fields"><label>Узел<select id="deployment"></select></label>'+
    stepper('tokens','Лимит токенов',limit||96,1000000)+
    '<label id="dimensionRow" hidden>Размерность<input id="dimension" readonly></label></div>'+
    '<label id="chatExternal" class="switchRow" hidden><input type="checkbox" role="switch" id="sendOutside">'+
      '<span>Внешняя обработка<small id="chatDestination"></small></span></label>'+
    '<label>Сообщение<textarea id="prompt" rows="3" placeholder="Введите сообщение для модели…" required></textarea></label>'+
    '<section class="inset" id="response" aria-live="polite" hidden><h3 id="answerState"></h3><div class="reply" id="answer"></div><small class="help" id="usage"></small></section>',
    'Отправить'+icon('arrow'),async()=>{
      const bearer=secretFrom($('dataKey').value);
      if(!/^zk_[0-9a-f]{32}\.[0-9a-f]{64}$/.test(bearer))return feedback('Укажите ключ клиента с префиксом zk_.',$('dataKey'));
      if(expectedKey&&bearer.split('.')[0]!==expectedKey)return feedback('Для проверки выбран другой ключ.',$('dataKey'));
      if(!$('prompt').value.trim())return feedback('Введите сообщение.',$('prompt'));
      const headers={Authorization:'Bearer '+bearer,'Content-Type':'application/json'};
      if($('sendOutside').required&&!$('sendOutside').checked)return feedback('Подтвердите отправку внешнему провайдеру.');
      if(!$('sendOutside').checked)headers['X-Zato-Policy']='private-only';
      if($('deployment').value)headers['X-Zato-Deployment']=$('deployment').value;
      const op=$('apiMode').value, input=$('prompt').value, model=$('chatModel').value;
      const max=$('tokens').valueAsNumber;
      const body=op==='llm.chat'?{model,max_tokens:max,messages:[{role:'user',content:input}]}:
        op==='llm.responses'?{model,input,max_output_tokens:max,store:false}:{model,input};
      if(op==='text.embed')headers['X-Zato-Output-Fingerprint']=find(model).output_fingerprint;
      $('response').hidden=false;
      $('answerState').textContent='Ожидаем ответ…';
      $('answer').textContent=$('usage').textContent='';
      $('response').scrollIntoView({block:'nearest'});
      const start=performance.now();
      const controller=new AbortController();
      const stop=$('abortChat');
      stop.hidden=false;
      stop.onclick=()=>controller.abort();
      const timer=setTimeout(()=>controller.abort(),60000);
      try {
        const res=await fetch(endpoint+textOperations[op][1],{method:'POST',headers,body:JSON.stringify(body),
          credentials:'omit',cache:'no-store',redirect:'error',signal:controller.signal});
        if(!res.ok){
          const errors={400:'Проверьте модель и лимит токенов.',401:'Ключ недействителен или отозван.',
            403:'Недостаточно прав у ключа.',404:'Модель недоступна с этим ключом.',
            413:'Слишком длинное сообщение.',429:'Достигнут лимит запросов.',
            502:'Узел вернул ошибку.',503:'Нет свободных подходящих узлов.',504:'Узел не ответил вовремя.'};
          $('response').hidden=true;
          feedback('HTTP '+res.status+' · '+(errors[res.status]||'Ошибка запроса.'));
          return;
        }
        const data=await res.json();
        const choice=data.choices?.[0], usage=data.usage;
        $('answerState').textContent='Ответ · '+Math.round(performance.now()-start)+' мс';
        if(op==='text.embed'){
          const vector=data.data[0].embedding;
          if(res.headers.get('X-Zato-Output-Fingerprint')!==find(model).output_fingerprint)
            throw new Error('fingerprint');
          $('answer').textContent='Размерность '+vector.length+' · Норма '+Math.hypot(...vector).toFixed(4);
        }else if(op==='llm.responses'){
          if(data.status==='incomplete')$('answerState').textContent=data.incomplete_details?.reason==='max_output_tokens'?
            'Увеличьте лимит токенов для полного ответа.':'Модель прервала ответ.';
          $('answer').textContent=data.output.filter(i=>i.type==='message')
            .flatMap(i=>i.content).map(p=>p.text||p.refusal).join('');
        }else{
          $('answer').textContent=choice?.message?.content||
            (choice?.finish_reason==='length'?'Лимит исчерпан. Увеличьте число токенов.':'Нет текста ответа.');
        }
        const countIn=usage?.prompt_tokens??usage?.input_tokens, countOut=usage?.completion_tokens??usage?.output_tokens;
        const counts=[countIn!=null?'Вход '+countIn:'',countOut!=null?'Выход '+countOut:''].filter(Boolean);
        $('usage').textContent=[counts.join(' · '),res.headers.get('X-Request-ID')].filter(Boolean).join('\n');
        $('response').scrollIntoView({block:'nearest'});
      }catch{
        $('response').hidden=true;
        feedback(controller.signal.aborted?'Ожидание остановлено.':'Не удалось получить ответ от шлюза.');
      }finally{
        clearTimeout(timer);
        stop.hidden=true;
        refresh(true);
      }
    });
  setupDataKey(key);
  const cancel=$('cancel');
  cancel.insertAdjacentHTML('beforebegin','<button type="button" class="secondary bad" hidden id="abortChat">Остановить</button>');
  function settings(force) {
    const id=$('chatModel').value;
    const op=$('apiMode').value, embed=op==='text.embed', selected=find(id);
    const offers=routesFor(op).get(id).offers;
    $('response').hidden=true;
    $('answer').textContent=$('usage').textContent='';
    $('modelHint').hidden=op==='llm.chat';
    $('modelHint').textContent=embed?'Отпечаток · '+short(selected.output_fingerprint):
      'Без истории. Шлюз передаёт store=false.';
    $('tokens').closest('.numeric').hidden=$('tokens').disabled=embed;
    $('dimensionRow').hidden=!embed;
    $('dimension').value=embed?offers[0].dimensions:'';
    $('prompt').placeholder=embed?'Введите текст для векторизации…':'Введите сообщение для модели…';
    if(force){
      const ids=[...new Set(offers.map(o=>o.node))];
      $('deployment').innerHTML=options([['','Автоматически'],...ids.map(n=>[n,nodeLabel(n)])]);
    }
    const available=offers.filter(o=>!$('deployment').value||o.node===$('deployment').value);
    const external=[...new Set(available.filter(o=>o.external).map(o=>o.provider))];
    $('chatExternal').hidden=!external.length;
    $('sendOutside').required=external.length>0&&available.every(o=>o.external);
    $('sendOutside').checked=false;
    $('chatDestination').textContent='Текст и IP клиента могут получить '+external.join(', ')+'.';
    const ranges=available.map(o=>o.tokens).filter(Boolean);
    const input=$('tokens');
    input.min=ranges.length?Math.min(...ranges.map(r=>r[0])):1;
    input.max=ranges.length?Math.max(...ranges.map(r=>r[1])):1000000;
    input.value=Math.max(Number(input.min),Math.min(Number(input.max),input.valueAsNumber||96));
  }
  function chooseMode(id){
    const choices=[...routesFor($('apiMode').value).keys()].map(name=>[name,name]);
    $('chatModel').innerHTML=options(choices,id);
    settings(true);
  }
  $('apiMode').onchange=()=>chooseMode($('chatModel').value);
  $('chatModel').onchange=()=>settings(true);
  $('deployment').onchange=()=>settings(false);
  chooseMode(model);
  $(key?'prompt':'dataKey').focus();
}

navigate();
refresh();

function copyText(label,text,parent=$('detail')) {
  const button=document.createElement('button');
  button.type='button';
  button.className='ui-button secondary';
  button.textContent=label;
  button.onclick=async()=>{
    try {await navigator.clipboard.writeText(text);button.textContent='Скопировано'}
    catch {
      const field=document.createElement('textarea');
      field.className='ui-control';
      field.readOnly=true;
      field.value=text;
      field.setAttribute('aria-label',label);
      button.replaceWith(field);
      field.select();
    }
  };
  parent.append(button);
}
function connectionCard(item,inline=false){
  const button=document.createElement('button');
  button.className='ui-button secondary';
  button.textContent='Как подключиться';
  button.onclick=()=>{
    const policy=item.policy;
    const rows=snapshot.models.filter(m=>policy.models.includes(m.id)).flatMap(m=>
      m.offers.filter(o=>policy.operations.includes(o.operation)&&policy.providers.includes(o.provider)&&
        (!policy.private_only||(!o.external&&o.processing_chain_private))).map(o=>
        [m.aliases[0]||m.id,o.operation,o.provider,o.external||!o.processing_chain_private?'внешняя обработка':'частная обработка',
          o.tokens?'токены '+o.tokens.join('–'):''].filter(Boolean).join(' · ')));
    const limits=item.limits||{};
    const text=[...new Set(rows),
      ...(limits.parallel?['Одновременно у клиента — '+limits.parallel]:[]),
      ...(limits.output?['Предел ответа Chat и Responses — '+limits.output+' токенов']:[]),
      'Параллельных запросов ключа — '+policy.max_inflight,
      item.expires?'До '+new Date(item.expires*1000).toLocaleString('ru-RU',{timeZoneName:'short'}):'Без срока',
      policy.allow_fallbacks?'Резерв по запросу':'Резерв выключен','Узел получает IP клиента.',
      'Перед подключением проверьте фактические лимиты в /api/v1/catalog.'].join('\n');
    const card=document.createElement('div');
    card.className='formGroup';
    card.innerHTML='<label>Адрес входа для клиента<input id="entry" type="url" placeholder="HTTPS"></label>'+
      '<p>Ключ передайте отдельно.</p><pre class="reply">'+esc(text)+'</pre><p role="alert" id="entryError"></p>';
    if(inline)button.replaceWith(card);
    else {show('Как подключиться','');$('detail').append(card)}
    const input=$('entry');
    input.oninput=()=>{
      card.querySelector('button,textarea')?.remove();
      try{
        const url=new URL(input.value);
        if(url.protocol!=='https:'||url.password||url.username||url.search||url.hash||url.pathname!=='/')throw Error();
        $('entryError').textContent='';
        copyText('Скопировать без ключа',url.origin+'/v1\n'+text,card);
      }catch{$('entryError').textContent='Укажите HTTPS-адрес без пути, пароля и параметров.'}
    };
    input.focus();
  };
  $('detail').append(button);
}
function requestTools(r) {
  const u=r.usage;
  if(u.prompt_tokens>0 && Number.isFinite(u.input_cache_read)&&u.input_cache_read>=0&&u.input_cache_read<=u.prompt_tokens){
    const share=u.input_cache_read/u.prompt_tokens;
    $('detail').insertAdjacentHTML('beforeend','<label>Кеш · '+(share*100).toFixed(1)+'% входа'+
      '<progress class="ui-cache" value="'+share+'" max="1"></progress>'+
      '<small>Остальной вход · '+(u.prompt_tokens-u.input_cache_read)+' токенов</small></label>');
  }
  if(r.context_chars){
    const c=r.context_chars;
    const label=document.createElement('p');
    label.textContent='Состав входа в символах · инструкции '+c.instructions+' · сообщения '+c.messages;
    $('detail').append(label);
  }
  if(r.task_id){
    const rows=snapshot.requests.filter(x=>x.tenant===r.tenant&&x.task_id===r.task_id);
    const summary=[...new Set(rows.map(x=>x.model))].map(model=>{
      const group=rows.filter(x=>x.model===model);
      const sum=field=>{
        const values=group.map(x=>x.usage[field]).filter(Number.isFinite);
        return values.length?values.reduce((a,b)=>a+b,0)+' ('+values.length+'/'+group.length+')':'—';
      };
      return '<p>'+code(model)+' · ошибок '+group.filter(x=>x.outcome!=='ok').length+
        ' · вход '+sum('prompt_tokens')+' · выход '+sum('completion_tokens')+' · кеш '+sum('input_cache_read')+'</p>';
    });
    $('detail').insertAdjacentHTML('beforeend','<div class="inset"><h3>Задача · '+rows.length+' выз.</h3>'+code(r.task_id)+
      summary.join('')+'<small>Только последние 50 запросов шлюза. В скобках — покрытие.</small></div>');
  }
  copyText('Скопировать квитанцию',[r.id,new Date(r.at).toISOString(),r.model||'—',r.outcome,'r'+r.revision].join(' · '));
}
function modelChecks(node) {
  const revision=snapshot.config.revision;
  for(const model of snapshot.models){
    const offer=model.offers.find(o=>o.node===node.id&&isChat(o));
    if(!offer)continue;
    const button=document.createElement('button');
    button.className='ui-button secondary';
    button.textContent='Проверить '+model.id;
    button.onclick=()=>{
      const rows=snapshot.requests.filter(r=>r.node===node.id&&r.operation==='check.chat'&&r.model===model.id);
      const history=rows.slice(0,5).map(r=>'<p>'+esc(time(r.at))+' · '+esc(r.check_mode)+' · '+esc(r.outcome)+'</p>').join('');
      form('Проверить модель','pulse','<div class="inset">'+code(node.id+' · '+model.id)+history+'</div>'+
        '<p>Один запрос «Reply with pong.» до 16 токенов, без резерва. '+
        (node.external?'Внешний провайдер может списать плату.':'Частный узел.')+'</p>'+
        (offer.features.includes('sse')?'<label class="switchRow"><input id="probeSSE" type="checkbox"><span>Проверить SSE</span></label>':''),
        'Отправить тест',async()=>{
          const data=await api(admin+'check-model',{node:node.id,model:model.id,stream:!!$('probeSSE')?.checked,external:node.external},revision);
          await complete(data.outcome==='ok'?'Модель ответила, ID совпал':'Проверка не пройдена · '+data.outcome);
        });
    };
    $('detail').append(button);
  }
}

// Inventory uses only the operator listener. Model IDs from providers are untrusted.
function inventoryName(id){
  const match=id.match(/^(.+)-sha256-([a-f0-9]{64})$/);
  return match?'<details><summary>'+code(match[1])+' · '+esc(short(match[2]))+'</summary>'+code(id)+'</details>':code(id);
}
function discoveryButton(node){
  if(!node.discovery)return '';
  return '<button type="button" class="ui-button secondary" id="openInventory">'+icon('box')+
    'Модели провайдера'+(node.discovery.changes?' · '+node.discovery.changes:'')+'</button>';
}
function inventory(node){
  const revision=snapshot.config.revision;
  const query=(action,body={})=>api(admin+'discovery',{node:node.id,action,...body},revision);
  const modes=[['manual','Вручную'],['notify','Сообщать']];
  if(!node.external&&snapshot.models.some(m=>m.offers.some(o=>o.node===node.id&&isChat(o))))modes.push(['auto','Авто']);
  const hints={
    manual:'Сверка по кнопке. Запросы к исчезнувшей модели возобновятся, когда сверка подтвердит её возврат.',
    notify:'Сверка каждые 5 минут. Изменения видны в списке узлов. Исчезнувшие модели перестают получать запросы.',
    auto:'Каждые 5 минут. Новая ревизия Chat с тем же именем заменит прежнюю только после тестов. Новые модели подключаются вручную.'
  };
  let mode=node.discovery.mode;
  form('Модели провайдера','box',
    '<div class="detailAction">'+code(nodeLabel(node.id))+'<button type="button" id="scanModels" class="secondary">'+icon('reload')+'Сверить</button></div>'+
    '<p class="help" role="status" id="scanInfo">Загружаем каталог…</p>'+
    (node.discovery.updated?'<div class="inset">'+state('Обновлено автоматически','ok')+inventoryName(node.discovery.updated)+'</div>':'')+
    '<div id="inventoryList" class="formGroup"></div>'+
    '<div class="formGroup"><strong>Сверка каталога</strong><vetka-segments id="syncMode" aria-label="Сверка каталога">'+
    modes.map(([key,label])=>'<button type="button" value="'+key+'" aria-pressed="'+(mode===key)+'">'+label+'</button>').join('')+
    '</vetka-segments><p class="help" id="modeHint">'+hints[mode]+'</p></div>',
    'Сохранить режим',async()=>{
      if(mode!==node.discovery.mode)await query('mode',{mode});
      await complete('Режим сверки сохранён');
    });
  const list=$('inventoryList'), info=$('scanInfo'), scan=$('scanModels');
  const submit=$('submit');
  submit.disabled=true;
  $('cancel').textContent='Закрыть';
  $('syncMode').addEventListener('select-option',e=>{
    mode=e.detail;
    $('modeHint').textContent=hints[mode];
    submit.disabled=mode===node.discovery.mode;
    list.querySelectorAll('button').forEach(b=>b.disabled=!submit.disabled);
  });
  const labels={unknown:'Не сверяли',active:'Подключена',new:'Новая',missing:'Нет у провайдера',changed:'Новая ревизия'};
  async function load(action){
    scan.disabled=true;
    info.textContent=action==='scan'?'Запрашиваем список у провайдера…':'Загружаем каталог…';
    try{
      const {rows,summary}=await query(action);
      if(!list.isConnected)return;
      const date=summary.checked?new Date(summary.checked*1000).toLocaleString('ru-RU'):'';
      info.textContent=(summary.error==='catalog'?'Каталог недоступен. Последние данные сохранены. ':
        summary.error==='check'?'Автообновление не прошло проверку. ':'')+
        (date?'Сверка · '+date:'Нажмите «Сверить», чтобы запросить список моделей.');
      const render=(filter='')=>{
        const found=rows.filter(r=>(r.id+' '+(r.next||'')).toLowerCase().includes(filter));
        const markup=found.slice(0,40).map((r,i)=>{
          const selectable=['new','changed'].includes(r.status);
          const action=selectable&&r.chat?'<button type="button" class="ui-button secondary" data-check="'+i+'">Проверить '+(r.status==='new'?'Chat':'ревизию')+'</button>':'';
          const vectors=selectable&&r.vectors?'<button type="button" class="ui-button secondary" data-vectors="'+i+'">Проверить векторы</button>':'';
          return '<div class="inset"><div class="detailAction">'+state(labels[r.status],r.status==='active'?'ok':r.status==='unknown'?'':'warn')+action+vectors+'</div>'+
            inventoryName(r.next||r.id)+(r.next?'<small>Было · '+esc(short(r.id))+'</small>':'')+
            (r.status==='missing'?'<small>Запросы остановлены. После возврата модели выполните сверку.</small>':'')+
            (selectable&&!r.chat&&!r.vectors?'<small>Нужен отдельный проверенный пакет. Для новых векторов используйте новое имя.</small>':'')+'</div>';
        }).join('');
        $('inventoryRows').innerHTML=markup||'<p class="help">Нет совпадений</p>';
        $('inventoryRows').querySelectorAll('button').forEach(b=>{
          b.disabled=mode!==node.discovery.mode;
          b.onclick=()=>check(found[Number(b.dataset.check??b.dataset.vectors)],b.hasAttribute("data-vectors"));
        });
        $('inventoryCount').textContent=found.length>40?'Первые 40 из '+found.length+'. Уточните поиск.':'';
      };
      list.innerHTML=(rows.length>6?'<input id="inventorySearch" type="search" class="ui-control" aria-label="Поиск модели" placeholder="Найти модель">':'')+
        '<div class="formGroup" id="inventoryRows"></div><small id="inventoryCount"></small>';
      if($('inventorySearch'))$('inventorySearch').oninput=e=>render(e.target.value.trim().toLowerCase());
      render();
    }catch(error){
      if(list.isConnected)info.textContent=error.message==='412'?'Конфигурация изменилась. Откройте узел заново.':'Сверка недоступна. Проверьте состояние узла и повторите.';
    }finally{scan.disabled=false}
  }
  function check(row,vectors){
    const id=row.next||row.id;
    form('Проверить модель','pulse','<div class="inset">'+code(node.id)+code(id)+'</div>'+
      (vectors?'<p>Проверим размерность, одиночный текст и пакет в float и base64. Будет создана отдельная модель. Для неё нужен новый индекс.</p>'+
      '<label class="switchRow"><input type="checkbox" required><span>Создать отдельное пространство векторов</span></label>':
      '<p>Шлюз отправит короткие тестовые запросы «Reply with pong.» и сверит формат ответа и ID модели.</p>'+
      '<p>'+(row.next?'Проверим все подключённые режимы этой модели. Публичное имя сохранится.':'Проверим Chat по профилю этого узла. Для доступа потребуется выдать права.')+'</p>')+
      (node.external?'<label class="switchRow"><input type="checkbox" required><span>Разрешаю запросы внешнему провайдеру. Возможна оплата.</span></label>':'')+
      '<p class="help">Изменения вступят в силу только после применения пакета.</p>',
      'Проверить',async()=>{
        try{
          const {digest}=await query('prepare',{id,vectors,external:node.external});
          const next=await api(admin+'console/inspect',{digest});
          if($('modal').open)reviewPackage(revision,digest,next);
        }catch(error){
          if(error.message==='412')throw error;
          feedback(error.message==='503'?'Узел занят или отключён. Повторите позже.':'Модель не прошла проверку каталога, ID или формата ответа. Активная конфигурация сохранена.');
        }
      });
    $('cancel').textContent='Назад';
    $('cancel').onclick=()=>inventory(node);
  }
  scan.onclick=()=>load('scan');
  load('view');
}
