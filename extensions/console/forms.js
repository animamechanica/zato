'use strict';

// HTTPS ingress serves the console and data API on one origin.
function dataOrigin() {
  return location.protocol==='https:' ? location.origin : 'http://'+location.hostname+':'+Number(snapshot.data_port);
}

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
  $('reveal').setAttribute('aria-label',visible?msg("Скрыть ключ"):msg("Показать ключ"));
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
    loginError(msg("Нужен ключ оператора с префиксом op_."));
    $('token').focus();
    return;
  }
  submit.disabled=$('pickFile').disabled=$('remember').disabled=true;
  submit.setAttribute('aria-busy','true');
  loginError();
  token=key;
  $('token').value='';
  setVisibility(false);
  try{
    const failed=$('remember').checked&&!await rememberLogin();
    if(!token)return;
    await refresh(true);
    if(failed&&snapshot)toast(msg("Не удалось сохранить вход. Он действует только в этой вкладке."));
  }finally{
    submit.disabled=$('pickFile').disabled=$('remember').disabled=false;
    submit.removeAttribute('aria-busy');
  }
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
  }catch{loginError(msg("Выберите файл ключа оператора, созданный командой bootstrap."))}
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
  const log=snapshot.logging;
  $('logging').title=msg("До 50 запросов за сутки ·")+" "+(!log?.available?msg("хранилище недоступно"):
    (log.local?msg("память и диск"):msg("в памяти"))+(log.otel?" "+msg("· отправка в OpenTelemetry"):''));
  $('logging').onclick=loggingForm;
  $('refreshModels').hidden=!!snapshot.stand||page!=='nodes'||!snapshot.nodes.some(n=>n.discovery);
  button.hidden=!!snapshot.stand;
  if(snapshot.stand)return;
  if(page==='network'){
    button.hidden=$('test').hidden=true;
    return;
  }
  if(page==='groups'){
    $('test').hidden=true;
    button.innerHTML=icon('plus')+msg("Новый пул");
    button.onclick=()=>editGroup();
    return;
  }
  if(page==='analytics'){
    $('test').hidden=true;
    button.innerHTML=icon('reload')+msg("Сбросить фильтры");
    button.onclick=clearReportFilters;
    return;
  }
  $('test').className='ui-button secondary';
  if(page==='map'){
    button.hidden=true;
    return;
  }
  $('test').hidden=page==='nodes'||!chatKeys().length||!chatModels().length;
  const modes=Object.keys(textOperations).filter(op=>snapshot.keys.some(k=>!k.policy.gateway&&k.policy.operations.includes(op))&&
    snapshot.models.some(m=>m.offers.some(o=>o.operation===op)));
  const action=page==='nodes'||!snapshot.models.length
    ?['plus',msg("Подключить узел"),()=>addServer()]
    :page==='keys'||!modes.length
      ?['plus',msg("Новый клиент"),()=>issueKey()]
      :['chat',modes.length===1&&modes[0]==='llm.chat'?msg("Открыть чат"):msg("Запрос к модели"),()=>openChat('','',undefined,'',modes)];
  button.innerHTML=icon(action[0])+action[1];
  button.onclick=action[2];
}
function loggingForm() {
  const cfg=snapshot.logging;
  const title=msg("Журнал запросов");
  if(!cfg?.available){
    show(title,"<p class=\"feedback\" role=\"alert\">"+msg("Хранилище статистики недоступно. Проверьте права на файл истории и свободное место.")+"</p>",'settings');
    return;
  }
  const toggle=(id,label,hint,checked,disabled=false)=>
    '<label class="switchRow"><input type="checkbox" role="switch" id="'+id+'"'+
    (checked?' checked':'')+(disabled?' disabled':'')+'><span>'+label+'<small>'+hint+'</small></span></label>';
  const counters=cfg.destination?"<div class=\"inset\"><span>"+msg("Получатель")+"</span>"+code(cfg.destination)+
    "<small>"+msg("С запуска шлюза · отправлено")+" "+number(cfg.sent)+" "+msg("· потеряно")+" "+number(cfg.dropped)+
    " "+msg("· ошибок отправки")+" "+number(cfg.failed_batches)+'</small></div>':'';
  form(title,'settings',
    "<div class=\"inset\"><strong>"+msg("Последние 50 запросов")+"</strong><small>"+msg("В памяти до 24 часов. Статистика по клиентам, ключам, узлам и моделям хранится отдельно 2 года.")+"</small></div>"+
    toggle('logLocal',msg("Сохранять на диске"),msg("До 50 записей за сутки. При отключении шлюз удалит их с диска."),cfg.local)+
    toggle('logNodes',msg("Сохранять историю узлов"),msg("Очередь, нагрузка и другие общие показатели частных узлов. Текущие значения доступны всегда."),cfg.node_history)+
    toggle('logOtel',msg("Отправлять в OpenTelemetry"),cfg.destination?
      msg("Только новые записи. Получатель увидит ID запроса, клиента и ключа, маршрут, статус и метрики."):
      msg("Задайте адрес коллектора в ZATO_OTLP_LOGS_ENDPOINT при запуске шлюза."),cfg.otel,!cfg.destination)+
    counters+(cfg.stderr?"<p class=\"warn\">"+msg("При запуске шлюза отдельно включён вывод событий в stderr.")+"</p>":''),
    msg("Сохранить"),async()=>{
      await api(admin+'logging',{local:$('logLocal').checked,node_history:$('logNodes').checked,otel:$('logOtel').checked},cfg.revision);
      await complete(msg("Настройки журнала сохранены"));
    },{note:msg("Без текстов, файлов, IP и секретов.")});
}
function detailActions(section,item) {
  if(section==='requests')requestTools(item);
  if(section==='keys'&&item.enabled!==false){
    const edit=document.createElement('button');
    edit.type='button';
    edit.id='editKey';
    edit.className='ui-button secondary';
    edit.innerHTML=icon('pencil')+msg("Изменить ключ");
    edit.onclick=()=>issueKey(item.tenant,item);
    $('detail').prepend(edit);
    connectionCard(item);
  }
  if(section==='nodes'){
    $('detail').insertAdjacentHTML('beforeend',discoveryButton(item));
    if(item.discovery)$('openInventory').onclick=()=>inventory(item);
  }
  if(section==='models'){
    const prices=document.createElement('button');
    prices.type='button';
    prices.id='editPrices';
    prices.className='ui-button secondary';
    prices.innerHTML=icon('chart')+msg("Тарифы модели");
    const revision=snapshot.config.revision;
    prices.onclick=()=>editPrices(item,revision);
    $('detail').append(prices);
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
    models:['chat',item.offers?.every(isChat)?msg("Открыть чат"):msg("Запрос к модели"),()=>openChat('',item.id)],
    keys:['stop',msg("Отозвать ключ"),()=>revoke(item)],
    nodes:['pencil',msg("Изменить узел"),()=>editNode(item)],
    config:['settings',msg("Сменить конфигурацию"),()=>packageForm()]
  };
  if(!actions[section])return;
  const [glyph,label,open]=actions[section];
  const button=document.createElement('button');
  button.type='button';
  button.id='manage';
  button.className=glyph==='stop'?'secondary bad':'secondary';
  button.innerHTML=icon(glyph)+label;
  button.onclick=open;
  if(section==='nodes')$('detail').prepend(button);
  else $('detail').append(button);
}
function editPrices(model,revision,index=0) {
  const offer=model.offers[index];
  const op=offer.operation;
  const local=!offer.external&&offer.processing_chain_private;
  const columns=local?['rate','reference']:['rate'];
  const headings={rate:msg("Мой тариф"),reference:msg("В облаке")};
  const tokens=isText(offer)||op==='decision.evaluate';
  const fields=[];
  if(tokens){
    fields.push(['input_per_million',msg("Входные токены")]);
    if(op!=='text.embed')fields.push(['output_per_million',msg("Выходные токены")]);
    fields.push(['cache_read_per_million',msg("Чтение кеша")],['cache_write_per_million',msg("Запись в кеш")]);
  }else if(op==='audio.speak')fields.push(['characters_per_million',msg("За 1 млн символов")]);
  else if(op.startsWith('audio.'))fields.push(['audio_per_minute',msg("За минуту аудио")]);
  fields.push(['per_request',msg("За вызов")]);
  const route=o=>nodeLabel(o.node)+' · '+(textOperations[o.operation]?.[0]||o.operation);
  const selector=model.offers.length===1?code(model.id+' · '+route(offer)):
    code(model.id)+'<label>'+msg("Узел и операция")+'<select id="priceRoute">'+options(model.offers.map((o,i)=>[String(i),route(o)]),String(index))+'</select></label>';
  const rows=fields.map(([field,label])=>'<span>'+label+'</span>'+columns.map(col=>{
    const current=offer.pricing?.[col]?.[field];
    return '<input id="'+col+'-'+field+'" inputmode="decimal" type="text" maxlength="32" aria-label="'+
      esc(headings[col]+' · '+label)+'" placeholder="—" value="'+(current??'')+'">';
  }).join('')).join('');
  const hint=msg("Без своего тарифа используется цена сервера. 0 означает бесплатно.");
  const provider=offer.provider_pricing;
  const detected=provider?'<p class="help">'+msg("Тариф сервера")+' · '+
    fields.filter(([f])=>provider[f]!=null).map(([f,label])=>label+' '+usd(provider[f])).join(' · ')+'</p>':'';
  form(msg("Тарифы модели"),'chart',selector+
    '<div class="priceGrid'+(local?' local':'')+'"><strong>USD</strong>'+
    columns.map(col=>'<strong>'+headings[col]+'</strong>').join('')+rows+'</div>'+
    detected+'<p class="help">'+(tokens?msg("Цены за 1 млн токенов. Без отдельной цены кеш считается по тарифу входа.")+' ':'')+
    hint+(local?' '+msg("Облачный тариф нужен только для сравнения."):'')+'</p>',
    msg("Сохранить"),async()=>{
      const pricing={};
      for(const col of columns){
        const prices={};
        for(const [field] of fields){
          const input=$(col+'-'+field);
          const raw=input.value.trim().replace(',','.');
          if(!raw)continue;
          if(!/^(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.test(raw)||Number(raw)>1e9||
              (Number(raw)===0&&/[1-9]/.test(raw.split(/e/i)[0])))
            return feedback(msg("Введите неотрицательную цену в USD."),input);
          prices[field]=Number(raw);
        }
        if(tokens&&Object.keys(prices).some(k=>k!=='per_request')){
          for(const [field] of fields.filter(([k])=>k==='input_per_million'||k==='output_per_million')){
            if(prices[field]==null)return feedback(msg("Заполните основные цены за токены. Для бесплатных укажите 0."),$(col+'-'+field));
          }
        }
        if(Object.keys(prices).length)pricing[col]=prices;
      }
      await api(admin+'deployments/'+encodeURIComponent(offer.node)+'/settings',
        {pricing:{[offer.id]:pricing},reason:'Model pricing · '+offer.id},revision);
      await complete(msg("Тарифы сохранены для новых запросов"));
    });
  if($('priceRoute')){
    const select=$('priceRoute');
    select.onchange=()=>editPrices(model,revision,Number(select.value));
    $('edit').addEventListener('input',()=>{
      select.disabled=[...$('edit').querySelectorAll('input')].some(i=>i.value!==i.defaultValue);
    });
  }
}
function stepper(id,label,value,max,min=1) {
  const attrs=max==null?'placeholder="'+msg("Авто")+'" aria-describedby="'+(id==='tokens'?'chatHints':'previewHints')+'"':
    'min="'+min+'" max="'+max+'" required';
  return '<div class="formGroup numeric"><label for="'+id+'">'+label+'</label>'+
    '<div class="number"><input type="number" id="'+id+'" '+attrs+' value="'+value+'">'+
    "<button type=\"button\" data-step=\"-1\" aria-label=\""+msg("Уменьшить")+"\">"+icon('minus')+'</button>'+
    "<button type=\"button\" data-step=\"1\" aria-label=\""+msg("Увеличить")+"\">"+icon('plus')+'</button></div></div>';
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
    "<button type=\"button\" id=\"cancel\" class=\"secondary\">"+msg("Отмена")+"</button>"+
    '<button class="'+(danger?'danger':'primary')+'" id="submit" type="submit">'+submit+'</button></div></form>',glyph);
  const edit=$('edit');
  $('cancel').onclick=()=>closePanel();
  function clearFieldError(){
    const field=edit.querySelector('[aria-errormessage="fieldError"]');
    field?.removeAttribute('aria-errormessage');
    field?.removeAttribute('aria-invalid');
    $('fieldError')?.remove();
  }
  // Keep the browser's constraints, but show the first error in the UI language.
  edit.addEventListener('invalid',e=>{
    e.preventDefault();
    const field=e.target;
    if(field!==edit.querySelector('input:invalid,textarea:invalid,select:invalid'))return;
    const details=field.closest('details');
    if(details)details.open=true;
    const error=document.createElement('p');
    error.id='fieldError';
    error.className='feedback';
    error.setAttribute('role','alert');
    error.textContent=field.type==='checkbox'?msg('Подтвердите выбор.'):
      field.validity.patternMismatch?msg('Латинские буквы, цифры, дефис, точка и подчёркивание.'):
      field.validity.typeMismatch?msg('Проверьте адрес.'):
      field.type==='number'&&!field.max?msg("Укажите целое число."):
      field.type==='number'?msg('Введите целое число от {min} до {max}.')
        .replace('{min}',field.min).replace('{max}',field.max):msg('Заполните поле.');
    clearFieldError();
    (field.closest('label,.numeric')||field).after(error);
    field.setAttribute('aria-invalid','true');
    field.setAttribute('aria-errormessage',error.id);
    field.focus();
  },true);
  edit.oninput=e=>{
    if(e.target.getAttribute('aria-errormessage')==='fieldError')clearFieldError();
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
      if(error.code==='node_in_use')return feedback(msg("Дождитесь завершения запросов на переносимых узлах."));
      if(error.code==='upgrade_in_progress')return feedback(msg("Шлюз обновляется. Повторите сохранение через минуту."));
      if(error.message==='409')return feedback(msg("Изменилось пространство векторов. Используйте новое имя модели и псевдоним."));
      if(error.message==='412')return complete(msg("Конфигурация изменилась. Проверьте её заново."));
      feedback(({400:msg("Проверьте значения полей и доступные модели."),404:msg("Объект больше недоступен. Обновите список.")})[error.message]||
        msg("Шлюз не подтвердил операцию. Обновите данные перед повтором."));
    } finally {
      button.removeAttribute('aria-busy');
      active.forEach(el=>el.disabled=false);
      $('dismiss').disabled=false;
    }
  };
}
async function complete(message) {
  await refresh(true);
  closePanel();
  if(snapshot)toast(message);
}
function modelTools(){
  return '<div class="modelTools"><button type="button" class="ui-button secondary" id="selectAllModels" data-select-models>'+
    msg("Выбрать все модели")+'</button><output aria-live="polite"></output></div>';
}
function choices(title,name,items) {
  return '<fieldset><legend>'+title+'</legend>'+(name==='models'?modelTools():'')+'<div class="pickList">'+
    items.map(([id,note],i)=>'<label><input type="checkbox" name="'+name+'" value="'+esc(id)+'"'+
      (i===0?' checked':'')+'>'+code(id)+'<small>'+esc(note)+'</small></label>').join('')+
    '</div></fieldset>';
}
function directory(initial=''){
  show(msg("Клиенты и ключи"),
    "<label>"+msg("Поиск по клиенту или ID ключа")+"<input class=\"ui-control\" type=\"search\" id=\"directorySearch\" maxlength=\"128\" autofocus></label>"+
    '<p role="status" id="directoryStatus"></p><div id="directoryItems"></div>'+
    "<div class=\"footer\"><button id=\"prevClients\" class=\"secondary\">"+msg("Назад")+"</button>"+
    "<button id=\"nextClients\" class=\"secondary\">"+msg("Далее")+"</button></div>",'key');
  const input=$('directorySearch'),list=$('directoryItems');
  let offset=0, seq=0, timer;
  input.value=initial;
  async function load(){
    const id=++seq;
    $('prevClients').disabled=$('nextClients').disabled=true;
    $('directoryStatus').textContent=msg("Ищем…");
    list.replaceChildren();
    try{
      const data=await api(admin+'tenants/search',{search:input.value.trim(),offset});
      if(!input.isConnected||id!==seq)return;
      const rows=data.items;
      $('directoryStatus').textContent=rows.length?msg("Записи")+" "+(offset+1)+'–'+(offset+rows.length)+
        " "+msg("· без истёкших и отозванных ключей"):msg("Ничего не найдено");
      $('prevClients').disabled=!offset;
      $('nextClients').disabled=!data.more;
      rows.forEach((item,i)=>{
        if(item.tenant!==rows[i-1]?.tenant){
          const section=document.createElement('section');
          section.className='inset';
          section.innerHTML='<div class="detailAction">'+code(item.tenant)+
            (item.enabled?'':state(msg("Приостановлен"),'warn'))+'</div>'+
            '<div class="ui-row">'+(item.enabled?"<button class=\"ui-button secondary sm\" data-add>"+msg("Ещё ключ")+"</button>":'')+
            '<button class="ui-button secondary sm" data-access>'+(item.enabled?msg("Приостановить"):msg("Возобновить"))+'</button></div>';
          if(item.enabled)section.querySelector('[data-add]').onclick=()=>issueKey(item.tenant);
          section.querySelector('[data-access]').onclick=()=>accessForm(item);
          list.append(section);
        }
        const row=document.createElement(item.id?'button':'p');
        row.className='directoryKey';
        if(item.id){
          row.innerHTML=code(item.id)+icon('next');
          row.onclick=()=>inspect('keys',item);
        }else row.textContent=msg("Действующих ключей нет");
        list.lastElementChild.append(row);
      });
    }catch{
      if(input.isConnected&&id===seq)$('directoryStatus').textContent=msg("Поиск недоступен. Повторите запрос.");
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
  const label=item.enabled?msg("Приостановить"):msg("Возобновить");
  form(label+" "+msg("доступ"),'key',"<p>"+msg("Клиент")+" "+code(item.tenant)+'</p><p>'+
    (item.enabled?msg("Все ключи клиента перестанут принимать новые запросы. Открытые потоки продолжат работу."):
    msg("Снова заработают все действующие ключи. Отозванные и истёкшие останутся недействительными."))+
    '</p>'+reasonField(msg("Например, по просьбе клиента")),label,async()=>{
      const reason=$('reason').value.trim();
      if(!reason)return feedback(msg("Укажите причину."),$('reason'));
      await api(admin+'tenants/access',{tenant:item.tenant,enabled:!item.enabled,reason});
      await complete(item.enabled?msg("Доступ приостановлен"):msg("Доступ возобновлён"));
    },{danger:item.enabled});
}
function issueKey(existing='',keyToEdit=null) {
  const revision=snapshot.config.revision;
  const original=keyToEdit?.policy;
  const models=snapshot.models;
  const external=new Set(models.flatMap(m=>m.offers.filter(o=>o.external).map(o=>o.provider)));
  const operations=[...new Set(models.flatMap(m=>m.offers.map(o=>o.operation)))];
  const providers=[...new Set(models.flatMap(m=>m.offers.map(o=>o.provider)))];
  const nodes=p=>[...new Set(models.flatMap(m=>m.offers.filter(o=>o.provider===p).map(o=>o.node)))];
  const missing=original?[...original.models.filter(id=>!models.some(m=>m.id===id)),
    ...original.operations.filter(id=>!operations.includes(id)),...original.providers.filter(id=>!providers.includes(id))]:[];
  const chooseOperations=operations.length>1||!!original&&!original.operations.includes(operations[0]);
  const keep=keyToEdit?.expires?new Date(keyToEdit.expires*1000).toLocaleString(uiLocale):msg("Бессрочно");
  form(keyToEdit?msg("Изменить ключ"):existing?msg("Дополнительный ключ"):msg("Новый клиент"),keyToEdit?'pencil':'key',
    (keyToEdit?'<div class="inset"><h3>'+esc(keyName(keyToEdit))+'</h3><p class="help">'+
      msg("Секрет останется прежним. Изменения действуют с нового запроса.")+'</p></div>'+
      (missing.length?'<label class="switchRow"><input type="checkbox" required><span>'+
        msg("Убрать недоступные права")+'<small>'+esc(missing.join(', '))+'</small></span></label>':''):
    "<label>"+msg("Клиент")+"<input autofocus required id=\"tenant\" maxlength=\"128\" pattern=\"[A-Za-z0-9._\\-]+\" placeholder=\""+msg("Например, demo-agent")+"\" spellcheck=\"false\">"+
    '<small>'+(existing?msg("Новый ключ получит доступ к заданиям этого клиента в пределах своих прав."):
      msg("Для дополнительного ключа выберите «Клиенты и ключи»."))+'</small></label>'+
    "<button type=\"button\" class=\"secondary\" id=\"findClient\" hidden>"+msg("Открыть найденного клиента")+"</button>")+
    '<div class="fields'+(keyToEdit?.expires?' datedKey':'')+'"><label>'+msg("Срок действия")+'<select id="expiry">'+
    options([...(keyToEdit?[['keep',keep]]:[]),['weekend',msg("До конца воскресенья")],['1',msg("24 часа")],['7',msg("7 дней")],['30',msg("30 дней")],['90',msg("90 дней")],
      ...(!keyToEdit||keyToEdit.expires?[['0',msg("Бессрочно")]]:[])],keyToEdit?'keep':'30')+'</select></label>'+
    stepper('parallel',msg("Параллельность"),original?.max_inflight??1,65535)+'</div>'+
    '<p role="status" id="weekend" hidden></p>'+
    choices(msg("Модели"),'models',models.map(m=>[m.id,(m.offers.every(o=>o.external)?msg("Внешняя ·")+" ":'')+m.aliases.join(', ')]))+
    (chooseOperations?choices(msg("Операции"),'operations',operations.map(op=>
      [op,''])):'')+
    choices(msg("Провайдеры"),'providers',providers.map(p=>[p,(external.has(p)?msg("Внешний ·")+" ":'')+nodes(p).join(', ')]))+
    (external.size?'<label class="switchRow" id="externalRow" hidden><input type="checkbox" role="switch" id="externalAccess">'+
      "<span>"+msg("Внешняя обработка")+"<small>"+msg("Выбранные внешние провайдеры смогут получать содержимое запросов и IP клиента.")+"</small></span></label>":'')+
    '<label class="switchRow"><input type="checkbox" role="switch" id="gatewayKey"><span>'+msg('Для другого ZATO')+
      '<small>'+msg('Этот ключ работает только между шлюзами. Для приложений оставьте переключатель выключенным.')+'</small></span></label>'+
    '<label class="switchRow"><input type="checkbox" role="switch" id="fallback">'+
    "<span>"+msg("Резервный маршрут")+"<small>"+msg("Разрешить клиенту другой узел при сбое.")+"</small></span></label>"+
    (keyToEdit?reasonField(msg("Например, изменение лимита")):''),
    keyToEdit?msg("Сохранить"):msg("Выдать ключ"),async()=>{
      const values=new FormData($('edit'));
      const ids=values.getAll('models'), allowed=values.getAll('providers');
      const ops=chooseOperations?values.getAll('operations'):operations;
      if(!ops.length)return feedback(msg("Выберите операцию."));
      if(!ids.length||!allowed.length)return feedback(msg("Выберите модель и провайдера."));
      const chosen=models.filter(m=>ids.includes(m.id));
      const eligible=o=>allowed.includes(o.provider)&&ops.includes(o.operation);
      if(chosen.some(m=>!m.offers.some(eligible))||
        ops.some(op=>!chosen.some(m=>m.offers.some(o=>o.operation===op&&eligible(o)))))
        return feedback(msg("Проверьте сочетание моделей, операций и провайдеров."));
      const outside=allowed.some(p=>external.has(p));
      if(outside&&!$('externalAccess')?.checked)return feedback(msg("Подтвердите внешнюю обработку или снимите выбор внешнего провайдера."));
      const weekend=$('expiry').value==='weekend';
      if(weekend&&(outside||ids.length!==1||allowed.length!==1||ops.length!==1||ops[0]!=='llm.chat'||
          $('parallel').valueAsNumber!==1||$('fallback').checked||
          !chosen[0].offers.some(o=>eligible(o)&&o.processing_chain_private)))
        return feedback(msg("Для пропуска выберите одну частную модель Chat, одного провайдера, одно место и отключите резерв."));
      const days=Number($('expiry').value);
      const tenant=existing||$('tenant').value;
      const expires=$('expiry').value==='keep'?keyToEdit.expires:weekend?weekendEnd:days?Math.floor(Date.now()/1000)+days*86400:null;
      const policy={gateway:$('gatewayKey').checked,operations:ops,models:ids,providers:allowed,private_only:!outside,
        allow_fallbacks:$('fallback').checked,max_inflight:$('parallel').valueAsNumber};
      if(keyToEdit){
        const reason=readReason();
        if(!reason)return;
        if(!outside&&!weekend&&!original.providers.some(p=>external.has(p)))policy.private_only=original.private_only;
        await api(admin+'keys/'+encodeURIComponent(keyToEdit.id)+'/settings',{
          previous:{policy:original,expires_at:keyToEdit.expires},settings:{policy,expires_at:expires},reason
        },revision);
        return complete(msg("Настройки ключа сохранены"));
      }
      let key;
      try{
        key=await api(admin+'keys',{tenant_id:tenant,new_tenant:!existing,expires_at:expires,policy});
      }catch(error){
        if(error.message!=='412'||existing)throw error;
        $('findClient').hidden=false;
        $('findClient').onclick=()=>directory(tenant);
        return feedback(msg("Такой клиент уже есть. Его дополнительные ключи могут видеть общие задания."),$('tenant'));
      }
      selectedKey=key.key_id;
      savedKey(tenant,key,!policy.gateway&&chosen.find(m=>m.offers.some(o=>(isText(o)||isApp(o))&&eligible(o)))?.id,ops,allowed);
      if(policy.gateway){
        $('secret').parentElement.insertAdjacentHTML('beforebegin','<div class="inset"><strong>'+msg("Для другого ZATO")+
          '</strong><small>'+msg("Адрес API")+'</small>'+code(dataOrigin())+'</div>');
      }
      connectionCard({policy,expires,tenant,id:key.key_id,limits:key.limits},true);
      refresh(true);
    },{note:keyToEdit?'':external.size?msg("По умолчанию только частная сеть"):(operations.length===1?operations[0]+' · ':'')+msg("Только частная сеть")});
  const monday=new Date();
  monday.setDate(monday.getDate()+7-(monday.getDay()+6)%7);
  monday.setHours(0,0,0,0);
  const weekendEnd=Math.floor(monday.getTime()/1000);
  function updatePass(){
    $('weekend').hidden=$('expiry').value!=='weekend';
    $('weekend').textContent=(existing||$('tenant').value||msg("Укажите клиента"))+" "+msg("· один частный Chat, одно место, без резерва. До")+" "+
      monday.toLocaleString(uiLocale,{timeZoneName:'short'});
  }
  if(!keyToEdit){
    if(existing){$('tenant').value=existing;$('tenant').readOnly=true}
    $('tenant').oninput=()=>{$('findClient').hidden=true;updatePass()};
  }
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
    alignChoices();
  };
  const editor=$('edit');
  if(original){
    $('gatewayKey').checked=!!original.gateway;
    $('fallback').checked=original.allow_fallbacks;
    for(const field of editor.querySelectorAll('[name=models],[name=providers],[name=operations]'))
      field.checked=original[field.name].includes(field.value);
  }
  const updateModels=modelSelection($('selectAllModels').closest('fieldset'));
  function consent(){
    if(!external.size)return;
    $('externalAccess').checked=false;
    $('externalRow').hidden=!new FormData(editor).getAll('providers').some(p=>external.has(p));
  }
  function alignChoices(event){
    updateModels();
    const chosen=new FormData(editor).getAll('models');
    const groups=models.filter(m=>chosen.includes(m.id)).map(m=>m.offers);
    // Keep explicit choices, otherwise suggest the only private match.
    function filter(name,sets){
      const fields=[...editor.querySelectorAll('[name='+name+']')];
      const available=new Set(sets.flat());
      const unique=new Set();
      for(const set of sets){
        if(fields.some(f=>f.checked&&set.includes(f.value)))continue;
        const safe=name==='providers'?set.filter(p=>!external.has(p)):set;
        if(safe.length===1)unique.add(safe[0]);
      }
      for(const field of fields){
        const valid=available.has(field.value);
        field.closest('label').hidden=!valid;
        field.closest('fieldset').hidden=!available.size;
        if(!valid)field.checked=false;
        else if(unique.has(field.value))field.checked=true;
      }
    }
    if(event?.target.name!=='operations')
      filter('operations',groups.map(offers=>[...new Set(offers.map(o=>o.operation))]));
    const active=chooseOperations?new FormData(editor).getAll('operations'):operations;
    const candidates=groups.flatMap(offers=>active.map(op=>
      [...new Set(offers.filter(o=>o.operation===op).map(o=>o.provider))]));
    filter('providers',candidates);
    // Keep every ambiguous or external choice explicit, including on edits.
    const field=editor.querySelector('[name=providers]');
    if(field&&!original&&!candidates.some(set=>set.length>1||set.some(p=>external.has(p))))
      field.closest('fieldset').hidden=true;
    consent();
  }
  editor.querySelectorAll('[name=models],[name=operations]').forEach(field=>field.onchange=alignChoices);
  editor.querySelectorAll('[name=providers]').forEach(field=>field.onchange=consent);
  if(original){
    consent();
    if(external.size)$('externalAccess').checked=!original.private_only&&!$('externalRow').hidden;
  }else alignChoices();
}
function savedKey(tenant,key,model,ops,providers) {
  show(msg("Ключ выдан"),"<p>"+msg("Сохраните ключ для")+" "+code(tenant)+msg(". Ключ показывается только один раз.")+"</p>"+
    '<div class="issuedSecret">'+icon('key')+'<code id="secret" aria-label="'+msg("Ключ доступа")+'"></code>'+
    '<button class="square" id="revealKey" aria-controls="secret">'+icon('eye')+'</button></div>'+
    '<div class="issuedActions"><button class="primary" id="copyKey" aria-live="polite">'+icon('copy')+msg("Скопировать ключ")+'</button>'+
    '<button class="ui-button ghost" id="saveKey">'+icon('download')+msg("Скачать .key")+'</button></div>'+
    '<div id="issuedNext"><button class="ui-button ghost" id="tryKey">'+icon('chat')+msg("Открыть чат")+'</button></div>','check');
  const copy=$('copyKey'),secret=$('secret'),reveal=$('revealKey');
  function display(visible){
    secret.textContent=visible?key.secret:'';
    reveal.title=visible?msg("Скрыть ключ"):msg("Показать ключ");
    reveal.setAttribute('aria-label',reveal.title);
    reveal.setAttribute('aria-pressed',String(visible));
  }
  display(false);
  reveal.onclick=()=>{
    display(!secret.textContent);
    if(!secret.textContent&&copy.textContent===msg("Выделено для копирования")){
      copy.innerHTML=icon('copy')+msg("Скопировать ключ");
    }
  };
  copy.onclick=async()=>{
    try {
      await navigator.clipboard.writeText(key.secret);
    }catch{
      if(!secret.isConnected)return;
      // Plain HTTP on a private network may not expose the Clipboard API.
      const visible=!!secret.textContent;
      display(true);
      window.getSelection().selectAllChildren(secret);
      let copied=false;
      try{copied=document.execCommand('copy')}catch{}
      if(!copied){
        copy.textContent=msg("Выделено для копирования");
        return;
      }
      display(visible);
    }
    copy.innerHTML=icon('check')+msg("Скопировано");
  };
  $('saveKey').onclick=()=>{
    const link=document.createElement('a');
    link.href=URL.createObjectURL(new Blob([key.secret+'\n'],{type:'text/plain'}));
    link.download=tenant+'.key';
    link.click();
    setTimeout(()=>URL.revokeObjectURL(link.href),1000);
  };
  $('tryKey').hidden=!model;
  if(model&&!ops.includes('llm.chat'))$('tryKey').innerHTML=icon('chat')+msg("Проверить ключ");
  $('tryKey').onclick=()=>{
    const item=snapshot.models.find(m=>m.id===model);
    const offers=item.offers.filter(o=>ops.includes(o.operation)&&providers.includes(o.provider));
    if(offers.some(isText))openChat(key.secret,model,undefined,'',ops);
    else openAppForm({...item,offers},offers.find(isApp).operation,key.secret);
  };
}
function reasonField(placeholder) {
  return "<label>"+msg("Причина изменения")+"<input id=\"reason\" required maxlength=\"512\" placeholder=\""+placeholder+'">'+
    "<small>"+msg("Запишется в аудит. Не указывайте секреты.")+"</small></label>";
}
function readReason() {
  const reason=$('reason').value.trim();
  if(reason && new TextEncoder().encode(reason).length<=512)return reason;
  feedback(msg("Укажите причину длиной до 512 байт."),$('reason'));
}
function revoke(item) {
  form(msg("Отозвать ключ"),'stop','<div class="inset"><h3>'+esc(item.tenant)+'</h3>'+code(item.id)+'</div>'+
    "<p>"+msg("Клиент потеряет доступ по этому ключу. Отменить отзыв нельзя.")+"</p>"+
    '<label class="switchRow"><input type="checkbox" role="switch" id="stopStreams">'+
    "<span>"+msg("Закрыть открытые потоки ·")+" "+snapshot.streams.filter(s=>s.key_id===item.id).length+
    "<small>"+msg("Без отметки потоки продолжатся. Остановка вычислений на узле не подтверждается.")+"</small></span></label>"+
    reasonField(msg("Например, плановая ротация")),msg("Отозвать ключ"),async()=>{
      const reason=readReason();
      if(!reason)return;
      const stopped=$('stopStreams').checked;
      const res=await api(admin+'keys/'+encodeURIComponent(item.id)+'/revoke',{reason,stop_streams:stopped});
      await complete(msg("Ключ отозван")+(stopped?" "+msg("· сигнал отправлен потокам:")+" "+res.streams_signalled:''));
    },{danger:true});
  $('reason').focus();
}

function reservationField(item){
  return '<label id="reserveRow">'+msg("Последнее место для клиента")+
    '<input id="reserveFor" list="ownerNames" maxlength="128" placeholder="'+msg("Без резерва")+'" value="'+esc(item.reserve_for||'')+'"'+(item.fixed_reserve?' disabled':'')+'>'+
    '<datalist id="ownerNames">'+options([...new Set(snapshot.keys.map(k=>k.tenant))].map(k=>[k,k]))+'</datalist>'+
    '<small>'+(item.fixed_reserve?msg("Резерв задан в конфигурации сервера."):msg("Резерв действует на весь пул. Очистите поле, чтобы снять его."))+'</small></label>';
}
function setReservation(values,limit){
  if($('reserveFor').disabled)return true;
  const owner=$('reserveFor').value.trim();
  const error=owner&&limit===1?msg("Для резерва нужно хотя бы два места в пуле."):
    !/^[a-zA-Z0-9._-]*$/.test(owner)?msg("Латинские буквы, цифры, дефис, точка и подчёркивание."):'';
  if(error){
    if($('capacity'))$('capacity').open=true;
    feedback(error,$('reserveFor'));
    return false;
  }
  values.reserve_for=owner;
  return true;
}
function editGroup(group){
  const creating=!group, revision=snapshot.config.revision;
  const members=snapshot.nodes.filter(n=>n.capacity_group===group?.id);
  const others=snapshot.nodes.filter(n=>n.capacity_group!==group?.id);
  const minimum=nodes=>Math.max(group?.fixed_reserve?2:1,...nodes.filter(n=>!n.inherits_limit).map(n=>n.max_inflight));
  const reason=reasonField(msg("Например, изменение лимита"));
  const title=creating?msg("Новый пул"):msg("Пул")+' · '+group.id;
  const moveList=others.length?'<details id="moveNodes" class="inset"'+(creating?' open':'')+'><summary>'+
    msg("Перенести узлы сюда")+'<span id="moveCount"></span></summary><div class="formGroup">'+
    '<p class="help">'+msg("Выбранные узлы покинут свои пулы при сохранении.")+'</p>'+
    '<div class="pickList">'+others.map((n,i)=>'<label><input type="checkbox" value="'+i+'">'+
      code(nodeLabel(n.id))+'<small>'+esc(n.capacity_group)+'</small></label>').join('')+'</div></div></details>':'';
  form(title,'nodeGroups',
    (creating?'<label>'+msg("Название пула")+'<input id="groupName" autofocus required maxlength="128" placeholder="gpu-1"></label>':'')+
    '<div class="formGroup">'+stepper('groupLimit',msg("Общий лимит"),group?.limit??1,65535,minimum(members))+
    '<p class="help">'+msg("Все узлы пула делят этот лимит одновременных запросов.")+'</p>'+
    '<p class="help" id="groupMinimum" role="status" hidden></p></div>'+
    (members.length?'<div class="inset groupMembers"><div><h3>'+msg("Узлы")+' · '+members.length+'</h3><small>'+msg("В работе")+'</small></div>'+
      members.map(n=>'<div>'+code(nodeLabel(n.id))+'<span>'+(n.inherits_limit?'<small>'+msg("Авто")+'</small> ':'')+n.inflight+' / '+
        (n.inherits_limit?'<span data-inherit></span>':n.max_inflight)+'</span></div>').join('')+'</div>':'')+
    moveList+reservationField(group||{})+reason+
    (!creating&&!members.length&&!group.fixed_reserve?'<button id="removeGroup" type="button" class="secondary bad">'+icon('stop')+msg("Удалить пул")+'</button>':''),
    creating?msg("Создать пул"):msg("Сохранить"),async()=>{
      const id=creating?$('groupName').value.trim():group.id;
      if(creating&&!/^[a-zA-Z0-9._-]+$/.test(id))
        return feedback(msg("Латинские буквы, цифры, дефис, точка и подчёркивание."),$('groupName'));
      if(creating&&snapshot.groups.some(g=>g.id===id))
        return feedback(msg("Имя уже занято. Выберите другое."),$('groupName'));
      const values={action:creating?'create':'update',id,limit:$('groupLimit').valueAsNumber,
        add_nodes:selected().map(n=>n.id),reason:readReason()};
      if(!values.reason||!setReservation(values,values.limit))return;
      await api(admin+'groups',values,revision);
      await complete(msg("Настройки сохранены"));
    });
  const selected=()=>Array.from(document.querySelectorAll('#moveNodes input:checked'),el=>others[el.value]);
  function update(){
    const added=selected(), limit=$('groupLimit'), all=[...members,...added];
    limit.min=minimum(all);
    const floor=all.find(n=>!n.inherits_limit&&n.max_inflight===Number(limit.min));
    const hint=$('groupMinimum');
    hint.hidden=Number(limit.min)===1;
    hint.textContent=floor?msg("Лимит пула не может быть ниже лимита узла {node} ({min}).").replace('{min}',limit.min).replace('{node}',()=>floor.id):
      msg("Для резерва нужно хотя бы два места в пуле.");
    hint.classList.toggle('warn',limit.valueAsNumber<Number(limit.min));
    if(creating&&!limit.dataset.manual)limit.value=Math.max(Number(limit.min),...added.map(n=>n.max_inflight));
    if($('moveCount'))$('moveCount').textContent=added.length?' · '+added.length:'';
    if($('removeGroup'))$('removeGroup').hidden=!!added.length;
    document.querySelectorAll('#edit [data-inherit]').forEach(el=>el.textContent=limit.value||'—');
    $('reserveRow').hidden=limit.valueAsNumber<2&&!$('reserveFor').value;
  }
  $('groupLimit').oninput=e=>{e.target.dataset.manual='1';update()};
  if($('moveNodes'))$('moveNodes').onchange=update;
  update();
  if($('removeGroup'))$('removeGroup').onclick=()=>{
    form(msg("Удалить пул"),'stop',code(group.id)+reason,msg("Удалить"),async()=>{
      const reason=readReason();
      if(!reason)return;
      await api(admin+'groups',{action:'delete',id:group.id,reason},revision);
      await complete(msg("Пул удалён"));
    },{danger:true});
    $('cancel').onclick=()=>editGroup(group);
  };
}
async function editNode(item) {
  const url=admin+'deployments/'+encodeURIComponent(item.id)+'/settings';
  const revision=snapshot.config.revision;
  show(msg("Изменить узел"),"<p id=\"loadingNode\" role=\"status\">"+msg("Загружаем настройки…")+"</p>",'pencil');
  const loading=$('loadingNode');
  let info;
  try {
    info=await api(url);
  }catch{
    loading.textContent=msg("Не удалось получить настройки. Обновите список узлов.");
    return;
  }
  if(!loading.isConnected||$('panel').hidden)return;
  if(info.revision!==revision||!snapshot.nodes.includes(item))
    return complete(msg("Конфигурация изменилась. Откройте настройки заново."));
  const chat=info.offerings.some(generatesText);
  const textOffers=info.offerings.filter(o=>o.approved&&!o.disabled&&generatesText(o));
  const fields=[['context',msg("Контекст")],['output',msg("Макс. ответ")]];
  const tokenFields=textOffers.map((o,i)=>
    '<fieldset><legend>'+esc(o.model)+' · '+textOperations[o.operation][0]+'</legend><div class="fields">'+
    fields.map(([field,label])=>'<label>'+label+'<input type="number" min="1" max="4294967295" id="'+field+i+
      '" placeholder="'+(o.provider_tokens[field]??'—')+'" value="'+(o.token_hints[field]??'')+'"></label>').join('')+
    '</div></fieldset>').join('');
  const models=[...new Set(info.offerings.filter(o=>o.approved&&!o.disabled).map(o=>o.upstream_model))];
  const wasOff=item.draining??(item.state==='draining');
  const peers=snapshot.nodes.filter(n=>n.id!==item.id&&n.capacity_group===item.capacity_group);
  const groupMin=Math.max(item.fixed_reserve?2:1,...peers.filter(n=>!n.inherits_limit).map(n=>n.max_inflight));
  const routes=snapshot.models.flatMap(m=>m.offers.filter(o=>o.node===item.id)
    .map(o=>({...o,label:m.id+' · '+o.operation})));
  const bindings=detailRows([
    [msg("Тип узла"),item.kind==='zato'?'ZATO':'OpenAI Compatible'],
    [msg("Провайдер"),item.provider],
    [msg("Приложение"),info.app.startsWith('linked-')?'HTTP API':info.app],
    ...(item.owner?[[msg("Владелец"),item.owner]]:[]),
    ...(item.window?[[msg("Расписание"),scheduleLabel(item.window)]]:[]),[msg("Доступ"),info.auth_mode==='file'?msg("Ключ на шлюзе"):msg("Без ключа")],
    [msg("Модели"),models]
  ]);
  form(msg("Изменить узел"),'pencil',
    '<div class="inset nodeInfo"><div class="detailAction"><h3>'+esc(item.id)+'</h3>'+
    state(item.external?msg("Внешний"):msg("Частный"),item.external?'warn':'ok')+'</div>'+
    code(info.base_url)+
    (item.can_set_key?'<button type="button" class="secondary" id="replaceKey">'+icon('key')+
       (info.auth_mode==='file'?msg("Заменить ключ"):msg("Добавить ключ"))+'</button>':'')+
    "<details><summary>"+msg("Подключение и модели")+"</summary><dl>"+bindings+'</dl>'+
    '<button type="button" class="secondary" id="changePackage">'+icon('settings')+msg("Сменить пакет")+"</button></details>"+discoveryButton(item)+'</div>'+
    "<label>"+msg("Название в консоли")+"<input id=\"nodeName\" maxlength=\"80\" placeholder=\""+esc(item.id)+'" value="'+esc(item.name)+'"></label>'+
    '<div class="formGroup"><div class="'+(chat?'fields':'formGroup')+'">'+
    stepper('nodeLimit',msg("Параллельность"),item.max_inflight,65535)+
    (chat?stepper('nodeTimeout',msg("Таймаут, с"),item.timeout_secs,90):'')+'</div>'+
    (chat?'<p class="help">'+msg("Таймаут до заголовков Chat и Responses — от 1 до 90 с.")+'</p>':'')+'</div>'+
    '<details id="capacity" class="inset"'+(peers.length?' open':'')+'><summary>'+
    '<span'+(hasPool(item)?'':' hidden')+'>'+msg("Лимит пула —")+' <span id="groupValue"></span> · </span>'+msg("Лимиты маршрутов")+'</summary>'+
    '<div class="formGroup">'+stepper('groupLimit',msg("Пул")+' '+esc(item.capacity_group),item.max_allowed,65535,groupMin)+
    '<p class="help">'+(peers.length?msg("Общий лимит одновременных запросов для узлов")+' '+esc([item,...peers].map(n=>n.id).join(', ')):
      msg("В пуле один узел. При необходимости лимит вырастет вместе с ним."))+'</p>'+
    reservationField(item)+
    routes.map((o,i)=>stepper('routeLimit'+i,esc(o.label),o.limit,65535)).join('')+
    '</div></details><p id="capacityHint" class="help" role="status" hidden></p>'+
    (tokenFields?'<details class="inset tokenNotes" id="tokenSettings"><summary>'+msg("Токены по моделям")+
      '</summary><p class="help">'+msg("Значения только для справки. Оставьте поле пустым, чтобы использовать данные провайдера.")+
      '</p>'+tokenFields+'</details>':'')+
    '<label class="switchRow"><input type="checkbox" role="switch" id="nodeEnabled"'+(wasOff?'':' checked')+'>'+
    "<span>"+msg("Принимать новые запросы")+"<small>"+msg("Текущие потоки завершатся в обычном режиме.")+"</small></span></label>"+
    '<p class="warn" id="drainWarning" hidden></p>'+
    reasonField(msg("Например, плановое обслуживание")),msg("Сохранить"),async()=>{
      const reason=readReason();
      if(!reason)return;
      const draining=!$('nodeEnabled').checked;
      const values={name:$('nodeName').value.trim(),max_inflight:$('nodeLimit').valueAsNumber,
        timeout_secs:chat?$('nodeTimeout').valueAsNumber:item.timeout_secs,draining,reason};
      const group=$('groupLimit').valueAsNumber;
      if(values.max_inflight>group){
        $('capacity').open=true;
        return feedback(msg("Увеличьте лимит пула или уменьшите параллельность узла."),$('groupLimit'));
      }
      if(group!==item.max_allowed)values.group_limit=group;
      const changed=routes.flatMap((o,i)=>{
        const n=$('routeLimit'+i).valueAsNumber;
        return n===o.limit?[]:[[o.id,n]];
      });
      if(changed.length)values.offer_limits=Object.fromEntries(changed);
      const edits=textOffers.flatMap((o,i)=>{
        const hints=Object.fromEntries(fields.flatMap(([field])=>{
          const input=$(field+i);
          return input.value?[[field,input.valueAsNumber]]:[];
        }));
        return fields.some(([field])=>hints[field]!==o.token_hints[field])?[[o.id,hints]]:[];
      });
      if(edits.length)values.token_hints=Object.fromEntries(edits);
      if(!setReservation(values,group))return;
      await api(url,values,revision);
      await complete(draining&&!wasOff?msg("Узел выведен из работы"):msg("Настройки узла сохранены"));
    });
  const active=$('nodeEnabled');
  active.onchange=()=>{
    const warn=$('drainWarning');
    warn.hidden=active.checked||wasOff;
    if(warn.hidden)return;
    const ready=new Set(snapshot.nodes.filter(n=>n.id!==item.id&&n.state==='ready').map(n=>n.id));
    const affected=snapshot.models.filter(m=>m.offers.some(o=>o.node===item.id&&
      !m.offers.some(other=>other.operation===o.operation&&ready.has(other.node))));
    warn.textContent=affected.length?msg("Без готового узла останутся маршруты для")+" "+affected.map(m=>m.aliases.join(', ')||m.id).join(', ')+'.':
      msg("Клиенты с привязкой к этому узлу потеряют доступ.");
  };
  const node=$('nodeLimit'), group=$('groupLimit');
  function updateCapacity(){
    const n=node.valueAsNumber, g=group.valueAsNumber;
    $('groupValue').textContent=group.value;
    $('reserveRow').hidden=g<2&&!$('reserveFor').value;
    const changed=routes.filter((o,i)=>$('routeLimit'+i).valueAsNumber!==o.limit);
    const lower=routes.filter((o,i)=>$('routeLimit'+i).valueAsNumber<n);
    const hint=$('capacityHint');
    hint.textContent=[
      n>g?msg("Увеличьте лимит пула или уменьшите параллельность узла."):'',
      changed.length?msg("Изменятся лимиты маршрутов")+' · '+changed.length:'',
      lower.length?msg("Лимит ниже, чем у узла")+' · '+[...new Set(lower.map(o=>o.operation))].join(', '):''
    ].filter(Boolean).join(' — ');
    hint.hidden=!hint.textContent;
  }
  node.oninput=()=>{
    const n=node.valueAsNumber;
    if(node.validity.valid){
      if(!peers.length&&!group.dataset.manual)group.value=Math.max(item.max_allowed,n);
      // Only expand routes that weren't independently capped before this edit.
      routes.forEach((o,i)=>{
        const input=$('routeLimit'+i);
        if(!input.dataset.manual&&o.limit>=item.max_inflight)input.value=Math.max(o.limit,n);
      });
    }
    updateCapacity();
  };
  $('capacity').oninput=e=>{
    e.target.dataset.manual='1';
    updateCapacity();
  };
  updateCapacity();
  if($('replaceKey'))$('replaceKey').onclick=()=>nodeKey(item,info);
  $('changePackage').onclick=()=>packageForm(item.id);
  if(item.discovery)$('openInventory').onclick=()=>inventory(item);
}

function packageForm(focus=null) {
  const {revision,digest:current}=snapshot.config;
  form(msg("Узлы и маршруты"),'settings',
    "<p>"+msg("Выберите пакет с настройками узлов, моделей и маршрутов. Перед применением вы увидите изменения.")+"</p>"+
    "<label>"+msg("Пакет на шлюзе")+"<select id=\"package\" autofocus></select></label>"+
    "<label>"+msg("SHA-256 пакета")+"<textarea id=\"digest\" required maxlength=\"66\" spellcheck=\"false\" rows=\"2\" placeholder=\""+msg("Вставьте 64 символа из zato validate")+"\"></textarea>"+
    "<small id=\"packageHint\">"+msg("Ищем пакеты в каталоге staged…")+"</small></label>",
    msg("Проверить пакет"),async()=>{
      const digest=$('digest').value.trim().toLowerCase();
      if(!/^[a-f0-9]{64}$/.test(digest))return feedback(msg("Введите 64 шестнадцатеричных символа."),$('digest'));
      const validation=await api(admin+'config/validate',{digest});
      if(validation.errors?.includes('embedding_space_conflict'))
        return feedback(msg("Изменилось пространство векторов. Используйте новое имя модели и псевдоним."),$('digest'));
      if(!validation.valid)return feedback(msg("Пакет не найден или не прошёл проверку. Проверьте каталог staged, сертификаты и разрешённые адреса."),$('digest'));
      const next=await api(admin+'console/inspect',{digest});
      reviewPackage(revision,digest,next,null,focus);
    });
  const field=$('digest'), select=$('package'), hint=$('packageHint');
  const items=[['',msg("Ввести SHA-256 вручную")],[current,msg("Текущий · r")+revision+' · '+short(current)]];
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
    if(previous&&previous!==current)items.push([previous,msg("Предыдущий ·")+" "+short(previous)]);
    if(base&&base!==current&&base!==previous)items.push([base,msg("Исходный ·")+" "+short(base)]);
    for(const id of staged)if(id!==base&&id!==current&&id!==previous)items.push([id,msg("Подготовлен ·")+" "+short(id)]);
    select.innerHTML=options(items,field.value);
    hint.textContent=items.length>2?msg("Сверьте SHA-256 с результатом zato validate."):
      msg("Новых пакетов нет. Поместите проверенный пакет в staged под именем его SHA-256.");
  }).catch(()=>{hint.textContent=msg("Список недоступен. Вставьте SHA-256 вручную.")});
}
function packageChanges(next,probe,focus) {
  const {impact,nodes,alias_changes:aliases}=next;
  const before=new Map(snapshot.nodes.map(n=>[n.id,n]));
  const focusedModels=new Set(nodes.find(n=>n.id===focus)?.models);
  for(const m of snapshot.models)if(m.offers.some(o=>o.node===focus))focusedModels.add(m.id);
  const probed=new Set(probe?(probe.offers||[probe.offer]).map(o=>o.model):[]);
  const models=next.model_changes.filter(m=>!probed.has(m.id));
  const revised=new Set(next.model_changes.map(m=>m.id));
  const affected=new Set([...revised,...aliases.map(a=>a.model)]);
  const settings=n=>[n.name||n.id,msg("мест")+" "+n.max_inflight,msg("таймаут")+" "+n.timeout_secs+" "+msg("с")].join(' · ');
  const rows=[];
  const external=new Set();
  for(const n of nodes){
    const old=before.get(n.id);
    const reset=impact.resets.includes(n.id);
    const settingsChanged=!old||reset||old.provider!==n.provider||old.external!==n.external||settings(old)!==settings(n);
    if(n.external&&(settingsChanged||n.changed_models.length||n.models.some(id=>affected.has(id))))external.add(n.provider);
    const updated=n.changed_models.filter(id=>!probed.has(id)&&!revised.has(id));
    if(!settingsChanged&&!n.removed_models.length&&!updated.length)continue;
    const status=!old?state(msg("Новый"),'ok'):reset?state(msg("Сброс настроек"),'warn'):
      next.state.drained.includes(n.id)?state(msg("Останется отключён"),'warn'):state(msg("Изменится"));
    rows.push({id:n.id,html:'<div class="detailAction">'+code(n.id+(n.id===n.provider?'':' · '+n.provider))+status+'</div>'+
      (settingsChanged?'<p>'+(old&&settings(old)!==settings(n)?esc(settings(old))+' → ':'')+esc(settings(n))+'</p>':'')+
      updated.map(id=>'<p>'+msg("Модель")+' · '+code(id)+'</p>').join('')+
      n.removed_models.map(id=>'<p class="warn">'+msg("Исчезнет ·")+' '+code(id)+'</p>').join('')});
  }
  for(const n of before.values())if(!nodes.some(next=>next.id===n.id))
    rows.push({id:n.id,html:'<div class="detailAction">'+code(n.id)+state(msg("Отключится"),'warn')+'</div>'});
  for(const change of impact.changes)for(const right of change.added)
    if(!right.private)external.add(right.provider);

  function section(primary){
    const selected=rows.filter(n=>(!focus||n.id===focus)===primary);
    const revisions=models.filter(m=>(!focus||focusedModels.has(m.id))===primary);
    const names=aliases.filter(a=>(!focus||focusedModels.has(a.model)||focusedModels.has(a.previous))===primary);
    return (revisions.length?'<div class="inset"><h3>'+msg("Изменения моделей")+'</h3>'+revisions.map(m=>
      '<div>'+state(m.previous?msg("Новая ревизия"):msg("Новая модель"),'warn')+'</div>'+code(m.id)+
      (m.dimensions?"<small>"+msg("Вектор ·")+" "+Number(m.dimensions)+" "+msg("значений")+"</small>":'')+
      (m.previous?"<small>"+msg("Было ·")+" "+esc(m.previous)+'</small>':'')+
      (m.revision!==m.id?"<small>"+msg("Ревизия ·")+" "+esc(m.revision)+'</small>':'')).join('')+'</div>':'')+
      (selected.length?'<details class="inset nodeInfo"'+(probe?'':' open')+'><summary>'+msg("Изменения узлов")+
        ' · '+selected.length+'</summary>'+selected.map(n=>n.html).join('')+'</details>':'')+
      aliasChanges(names);
  }
  const other=focus?section(false):'';
  const warning=external.size?'<div class="ui-notice warning">'+icon('server')+'<div><strong>'+msg("Внешняя обработка")+
    ' · '+esc([...external].join(', '))+'</strong>'+msg("Проверьте права ключей на передачу данных.")+'</div></div>':'';
  return warning+section(true)+(other?'<h3>'+msg("Другие изменения")+'</h3>'+other:'');
}
// Derive the tests from currently authorized offers. An alias can move while
// the canonical route remains untouched, so both names are selectable.
function trialRoutes(focus,probe){
  const checked=probe&&new Set((probe.offers||[probe.offer]).map(o=>o.model));
  const routes=[];
  for(const key of snapshot.keys){
    for(const model of snapshot.models){
      if(checked&&!checked.has(model.id))continue;
      const profiles=new Map();
      for(const o of model.offers){
        if(!allowedBy(key.policy,model,o))continue;
        const id=o.operation+' '+o.profile;
        if(!profiles.has(id))profiles.set(id,[]);
        profiles.get(id).push(o);
      }
      for(const offers of profiles.values()){
        if(focus&&!offers.some(o=>o.node===focus))continue;
        for(const name of [...model.aliases,model.id]){
          routes.push({key,name,offers});
        }
      }
    }
  }
  return routes;
}
function trialCases({key,name,offers}){
  const {operation,profile}=offers[0],cases=[],labels=[];
  const base=operation==='llm.chat'?{messages:null}:operation==='llm.responses'?{input:null,store:false}:
    operation==='decision.evaluate'?{state:null,questions:null}:
    Object.fromEntries(['input','file'].filter(k=>offers.some(o=>o.parameters.includes(k))).map(k=>[k,null]));
  function add(label,params={},features=[],input_bytes=1024,extra={}){
    const row={key_id:key.id,model:name,operation,profile,parameters:{...base,...params},features,input_bytes,...extra};
    labels.push(label);
    cases.push(row);
  }
  add(msg("Базовый запрос"));
  if(generatesText(offers[0]))add('SSE',{stream:true},['sse']);
  if(operation==='llm.chat'){
    const tools=[{type:'function',function:{name:'ping'}}];
    add('tools',{tools});
    add('response_format · json_object',{response_format:{type:'json_object'}});
    add('tools + SSE',{tools,stream:true},['sse']);
    add('reasoning_effort',{reasoning_effort:'none'});
    for(const feature of ['input_image','input_audio','input_video','input_file'])add(feature,{},[feature]);
  }
  if(operation==='audio.transcribe')add('diarized_json',{response_format:'diarized_json',chunking_strategy:'auto'},['diarization']);
  for(const size of [65536,1048576])add(number(size)+' '+msg("Б"),{},[],size);
  if(operation==='audio.speak')add('input · 4096',{},[],4096,{input_chars:4096});
  const seen=new Set(cases.map(c=>JSON.stringify(c)));
  const encoder=new TextEncoder();
  let bytes=encoder.encode(JSON.stringify(cases)).length,truncated=false;
  const unique=(label,...args)=>{
    if(truncated)return;
    add(label,...args);
    const id=JSON.stringify(cases.at(-1));
    if(!seen.has(id))truncated=cases.length>64||(bytes+=encoder.encode(id).length+1)>125000;
    if(truncated||seen.has(id)){cases.pop();labels.pop()}else seen.add(id);
  };
  for(const o of offers){
    if(truncated)break;
    for(const feature of o.features)if(feature!=='sse')unique(feature,{},[feature]);
    for(const [field,domain] of Object.entries(o.domains||{})){
      for(const value of (Array.isArray(domain)?domain:[domain.min,domain.max]))
        unique(field+' · '+value,{[field]:value});
    }
    for(const field of o.parameters){
      if(!['stream','tools','max_tokens','max_output_tokens','max_completion_tokens'].includes(field)&&
        !Object.hasOwn(base,field)&&!Object.hasOwn(o.domains||{},field))unique(field,{[field]:null});
    }
  }
  return {cases,labels,truncated};
}

function modelReview(node,{id,enabled}){
  const names=[...node.changed_models,...node.removed_models].filter(name=>name!==id);
  return '<div class="inset">'+code(nodeLabel(node.id))+code(id)+
    (names.length?'<small>'+msg("Имя в ZATO")+' · '+esc(names.join(', '))+'</small>':'')+'</div>'+
    '<p>'+(enabled?msg("На этом узле восстановятся все ранее подключённые операции модели."):
      msg("На этом узле модель перестанет принимать новые запросы. Настройки модели и ключей сохранятся."))+'</p>'+
    (enabled&&node.external?'<p class="warn">'+msg("Внешняя обработка")+' · '+esc(node.provider)+'. '+msg("Проверьте права ключей на передачу данных.")+'</p>':'');
}
function reviewPackage(revision,digest,next,probe=null,focus=probe?.card.node,toggle=null) {
  const eligible=toggle?[]:trialRoutes(focus,probe);
  const prev=snapshot.nodes;
  const impact=next.impact;
  const right=r=>esc([r.model,...r.aliases,r.operation,r.provider,
    r.private?msg("частная обработка"):msg("внешняя обработка")].join(' · '));
  const changes=impact.changes.map(c=>'<details class="metricDetails"><summary>'+
    esc(c.tenant+' · '+short(c.key)+(c.enabled?'':" "+msg("· приостановлен")))+
    (toggle?'':' · +'+c.added.length+' / −'+c.removed.length)+'</summary>'+code(c.key)+
    c.added.map(r=>"<p class=\"warn\">"+msg("Добавится ·")+" "+right(r)+'</p>').join('')+
    c.removed.map(r=>"<p>"+msg("Исчезнет ·")+" "+right(r)+'</p>').join('')+'</details>').join('');
  const title=toggle?(toggle.enabled?msg("Подключить модель"):msg("Отключить модель")):msg("Применить конфигурацию");
  const access=toggle&&changes?(toggle.enabled?msg("Получат доступ к маршруту"):msg("Потеряют доступ к маршруту")):msg("Права доступа");
  const overview=toggle?modelReview(next.nodes.find(n=>n.id===focus),toggle):
    (probe?'':'<div class="detailAction">'+state(msg("Пакет проверен"),'ok')+code('r'+revision+' → '+short(digest))+'</div>')+
    (probe?probeSummary(probe):next.elapsed_ms!=null?'<p>'+msg('Проверка пройдена')+' · '+ms(next.elapsed_ms)+'</p>':'')+
    packageChanges(next,probe,focus);
  form(title,toggle?'box':'settings',overview+
    "<div class=\"inset\"><h3>"+access+"</h3>"+(changes||"<p>"+msg("Без изменений")+"</p>")+'</div>'+
    (eligible.length?'<details class="inset nodeInfo"><summary>'+msg("Совместимость маршрутов")+'</summary>'+
      '<label>'+msg("Ключ и модель")+'<select id="trial">'+
      options(eligible.map(({key,name,offers},i)=>[String(i),[keyName(key),name,offers[0].operation,offers[0].profile].join(' · ')]),'0')+
      "</select></label><button type=\"button\" class=\"secondary\" id=\"rehearse\">"+msg("Сравнить маршруты")+"</button>"+
      "<small>"+msg("Без сетевых вызовов модели и временных ограничений узлов.")+"</small><div id=\"trialResult\" role=\"status\"></div></details>":'')+
    (impact.jobs.length?"<details class=\"metricDetails\"><summary>"+msg("Недоступные задания ·")+" "+impact.jobs.length+
      '</summary>'+impact.jobs.map(j=>'<p>'+esc(j.tenant)+' · '+code(j.id)+'</p>').join('')+'</details>':'')+
    (impact.resets.length?"<p class=\"warn\">"+msg("Настройки и блокировка сбросятся для узлов")+" "+esc(impact.resets.join(', '))+'.</p>':'')+
    (prev.some(n=>n.discovery?.mode==='auto'&&next.state.discovery?.[n.id]==='notify')?"<p class=\"warn\">"+msg("После отката автоматическая замена будет приостановлена. Изменения появятся в списке узлов.")+"</p>":'')+
    (probe&&!changes?'<p>'+msg("Чтобы использовать модель, выдайте клиенту ключ с доступом к ней.")+'</p>':'<p>'+msg("Открытые потоки продолжат работу на прежней ревизии.")+'</p>')+
    (impact.required?'<label class="switchRow"><input type="checkbox" required id="acceptChanges">'+
      "<span>"+msg("Подтверждаю перечисленные изменения доступа и настроек")+"</span></label>":''),
    toggle?(toggle.enabled?msg("Подключить"):msg("Отключить")):msg("Применить"),async()=>{
      const edit=$('edit');
      const result=await api(admin+'config/activate',{digest,confirmation:impact.confirmation},revision);
      if(toggle){
        await refresh(true);
        if(edit.isConnected&&snapshot?.config.revision===result.revision){
          toggle.back();
          toast(toggle.enabled?msg("Модель подключена"):msg("Модель отключена"));
        }else if(edit.isConnected)closePanel();
        return;
      }
      await complete(msg("Активна конфигурация r")+result.revision);
    });
  if(toggle)$('cancel').onclick=toggle.back;
  if(!eligible.length)return;
  const trial=$('trial'), output=$('trialResult'), button=$('rehearse');
  trial.onchange=()=>output.textContent='';
  button.onclick=async()=>{
    button.disabled=trial.disabled=true;
    const {cases,labels,truncated}=trialCases(eligible[Number(trial.value)]);
    output.textContent=msg("Сравнение…");
    try{
      const data=await api(admin+'rehearse',{digest,cases});
      if(data.revision!==revision||data.digest!==digest)throw Error();
      const changed=[],other=[];
      data.cases.forEach((c,i)=>{
        const flags=[c.lost&&msg("Потеря доступа"),c.space_changed&&msg("Изменилось пространство векторов"),
          c.became_external&&msg("Внешняя обработка"),...c.new_external_providers].filter(Boolean);
        const reason=!c.after.selected&&(c.after.error||c.after.rejected?.find(r=>r.reason!=='provider_policy')?.reason);
        const destination=r=>r.selected?[r.node,r.resolved,r.model_revision,r.selected].filter(Boolean).join(' · '):'—';
        const from=destination(c.before),to=destination(c.after);
        const row='<p><strong>'+esc(labels[i])+'</strong> · '+esc(from)+(from===to?'':' → '+esc(to))+
          (reason?' · '+esc(reasonText(reason)):'')+(flags.length?'<br><span class="warn">'+esc(flags.join(' · '))+'</span>':'')+'</p>';
        (flags.length||from!==to?changed:other).push(row);
      });
      const n=cases.length;
      output.innerHTML='<p>'+msg("Было доступно")+" "+data.cases.filter(c=>c.before.selected).length+'/'+n+msg(" · станет")+" "+
        data.cases.filter(c=>c.after.selected).length+'/'+n+msg(" · потеряно")+" "+data.cases.filter(c=>c.lost).length+'</p>'+
        (data.space_conflict?'<p class="warn">'+msg("Конфликт пространств векторов")+'</p>':'')+
        (truncated?'<p>'+msg("Показаны первые 64 проверки.")+'</p>':'')+
        changed.join('')+(other.length?'<details><summary>'+msg("Без изменений")+' · '+other.length+'</summary>'+other.join('')+'</details>':'');
    }catch{output.textContent=msg("Сравнение недоступно. Проверьте ревизию, ключ и лимиты.")}
    finally{button.disabled=trial.disabled=false}
  };
}
function dataKeyField(expectedKey='') {
  return "<label for=\"dataKey\">"+msg("Ключ доступа")+"<span class=\"password\">"+icon('key')+
    '<input required id="dataKey" type="password" placeholder="zk_…" autocomplete="off">'+
    "<button class=\"square\" id=\"pickData\" type=\"button\" aria-label=\""+msg("Выбрать файл ключа")+"\">"+icon('file')+'</button></span>'+
    '<small>'+(expectedKey?msg("Используйте ключ из проверки маршрута ·")+" "+esc(short(expectedKey)):
      msg("Нужен ключ клиента. Ключ оператора не подходит."))+'</small></label>'+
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
    }catch{if(input.isConnected)feedback(msg("Выберите файл ключа клиента."),input)}
  };
}
function chatFileTypes(features) {
  const formats={
    input_image:[msg("Изображения"),['png','jpg','jpeg','webp','gif']],
    input_audio:[msg("Аудио"),['wav','mp3','flac','ogg','opus','m4a','aac']],
    input_video:[msg("Видео"),['mp4','webm','mov']],
    input_file:[msg("Документы"),['pdf','txt']]
  };
  return Object.keys(formats).filter(k=>features.includes(k))
    .map(kind=>({kind,label:formats[kind][0],extensions:formats[kind][1]}));
}
async function chatPart({file,kind,ext}){
  const data=await new Promise((resolve,reject)=>{
    const reader=new FileReader();
    reader.onload=()=>resolve(reader.result.split(',')[1]);
    reader.onerror=reader.onabort=reject;
    reader.readAsDataURL(file);
  });
  if(kind==='input_audio')return {type:'input_audio',input_audio:{data,format:ext}};
  if(kind==='input_file')return {type:'file',file:{filename:file.name,file_data:data}};
  const family=kind==='input_video'?'video':'image', type=family+'_url';
  const mime=family+'/'+({jpg:'jpeg',mov:'quicktime'}[ext]||ext);
  return {type,[type]:{url:'data:'+mime+';base64,'+data}};
}
function openChat(key='',model='',limit,expectedKey='',allowed=Object.keys(textOperations)) {
  const catalog=snapshot.models.filter(m=>m.offers.some(isText));
  const routes=routesFor();
  const find=id=>routes.get(id)?.model;
  const modes=Object.keys(textOperations).filter(op=>allowed.includes(op)&&catalog.some(m=>m.offers.some(o=>o.operation===op)));
  const startMode=modes.find(op=>find(model)?.offers.some(o=>o.operation===op))||modes[0];
  const title=modes.length>1?msg("Запрос к модели"):startMode==='llm.chat'?msg("Чат с моделью"):textOperations[startMode][0];
  const endpoint=dataOrigin()+'/v1';
  let attachments=[], fileTypes=[], fileOffers=[];
  const eligible=items=>fileOffers.filter(o=>items.every(a=>o.features.includes(a.kind)));
  const budget=offers=>Math.min(8388608,Math.max(...offers.map(o=>o.max_input_bytes)));
  form(title,'chat',
    dataKeyField(expectedKey)+
    '<label'+(modes.length===1?' hidden':'')+">"+msg("Тип запроса")+"<select id=\"apiMode\">"+
      options(modes.map(op=>[op,textOperations[op][0]]),startMode)+'</select></label>'+
    "<label>"+msg("Модель")+"<select id=\"chatModel\"></select><small id=\"modelHint\" hidden></small></label>"+
    "<div class=\"fields\"><label>"+msg("Узел")+"<select id=\"deployment\"></select></label>"+
    stepper('tokens',msg("Лимит токенов"),limit??'')+
    "<label id=\"dimensionRow\" hidden>"+msg("Размерность")+"<input id=\"dimension\" readonly></label></div>"+
    '<p class="help tokenAdvice" id="chatHints" aria-live="polite"></p>'+
    '<label id="chatExternal" class="switchRow" hidden><input type="checkbox" role="switch" id="sendOutside">'+
      "<span>"+msg("Внешняя обработка")+"<small id=\"chatDestination\"></small></span></label>"+
    "<label>"+msg("Сообщение")+"<textarea id=\"prompt\" rows=\"3\" placeholder=\""+msg("Введите сообщение для модели…")+"\" required></textarea></label>"+
    '<div id="chatMedia" hidden><div class="row">'+
    '<button type="button" class="secondary" id="attach" aria-describedby="fileTypes">'+icon('file')+msg("Прикрепить")+'</button>'+
    '<small class="help" id="fileTypes"></small><input type="file" id="chatFiles" multiple hidden></div>'+
    '<div id="attachments" aria-live="polite"></div></div>'+
    '<section class="inset" id="response" aria-live="polite" hidden><h3 id="answerState"></h3><div class="reply" id="answer"></div><small class="help" id="usage"></small></section>',
    msg("Отправить")+icon('arrow'),async()=>{
      const bearer=secretFrom($('dataKey').value);
      if(!/^zk_[0-9a-f]{32}\.[0-9a-f]{64}$/.test(bearer))return feedback(msg("Укажите ключ клиента с префиксом zk_."),$('dataKey'));
      if(expectedKey&&bearer.split('.')[0]!==expectedKey)return feedback(msg("Для проверки выбран другой ключ."),$('dataKey'));
      if(!$('prompt').value.trim()&&!attachments.length)return feedback(msg("Введите сообщение."),$('prompt'));
      const headers={'X-Zato-App':'zato-console',Authorization:'Bearer '+bearer,'Content-Type':'application/json'};
      if($('sendOutside').required&&!$('sendOutside').checked)return feedback(msg("Подтвердите отправку внешнему провайдеру."));
      if(!$('sendOutside').checked)headers['X-Zato-Policy']='private-only';
      if($('deployment').value)headers['X-Zato-Deployment']=$('deployment').value;
      const op=$('apiMode').value, input=$('prompt').value, model=$('chatModel').value;
      const max=op!=='text.embed'&&$('tokens').value?$('tokens').valueAsNumber:undefined;
      if(max!==undefined&&!Number.isSafeInteger(max))return feedback(msg("Укажите целое число."),$('tokens'));
      const body=op==='llm.chat'?{model,max_tokens:max,messages:[{role:'user',content:input}]}:
        op==='llm.responses'?{model,input,max_output_tokens:max,store:false}:{model,input};
      let maxBytes;
      if(attachments.length){
        const routes=eligible(attachments).filter(o=>!o.external||$('sendOutside').checked);
        if(!routes.length)return feedback(msg("Подтвердите отправку внешнему провайдеру."),$('sendOutside'));
        maxBytes=budget(routes);
        try {
          const parts=await Promise.all(attachments.map(chatPart));
          if(input.trim())parts.unshift({type:'text',text:input});
          body.messages[0].content=parts;
        }catch{return feedback(msg("Не удалось прочитать файл."),$('attach'))}
      }
      const payload=JSON.stringify(body);
      if(attachments.length&&new Blob([payload]).size>maxBytes)
        return feedback(msg("Слишком большой запрос для выбранного узла."),$('attach'));
      if(op==='text.embed')headers['X-Zato-Output-Fingerprint']=find(model).output_fingerprint;
      $('response').hidden=false;
      $('answerState').textContent=msg("Ожидаем ответ…");
      $('answer').textContent=$('usage').textContent='';
      $('response').scrollIntoView({block:'nearest'});
      const start=performance.now();
      const controller=new AbortController();
      const stop=$('abortChat');
      stop.hidden=false;
      stop.onclick=()=>controller.abort();
      const timer=setTimeout(()=>controller.abort(),op==='text.embed'?125000:60000);
      try {
        const res=await fetch(endpoint+textOperations[op][1],{method:'POST',headers,body:payload,
          credentials:'omit',cache:'no-store',redirect:'error',signal:controller.signal});
        if(!res.ok){
          const errors={400:msg("Проверьте модель и лимит токенов."),401:msg("Ключ недействителен или отозван."),
            403:msg("Недостаточно прав у ключа."),404:msg("Модель недоступна с этим ключом."),
            413:attachments.length?msg("Слишком большой запрос для выбранного узла."):msg("Слишком длинное сообщение."),429:msg("Достигнут лимит запросов."),
            502:msg("Узел вернул ошибку."),503:msg("Нет свободных подходящих узлов."),504:msg("Узел не ответил вовремя."),
            508:msg("Обнаружен цикл или превышен лимит в четыре шлюза.")};
          $('response').hidden=true;
          const reason=(await res.json().catch(()=>null))?.error?.code;
          const note=reason==='context_length_exceeded'?msg("Запрос не помещается в контекст модели."):
            reason==='invalid_max_tokens'?msg("Провайдер отклонил запрошенное число токенов."):
            reason==='output_limit'?msg("Превышен лимит клиента."):errors[res.status];
          feedback('HTTP '+res.status+' · '+(note||msg("Ошибка запроса.")));
          return;
        }
        const data=await res.json();
        const choice=data.choices?.[0], usage=data.usage;
        $('answerState').textContent=msg("Ответ ·")+" "+Math.round(performance.now()-start)+" "+msg("мс");
        if(op==='text.embed'){
          const vector=data.data[0].embedding;
          if(res.headers.get('X-Zato-Output-Fingerprint')!==find(model).output_fingerprint)
            throw new Error('fingerprint');
          $('answer').textContent=msg("Размерность")+" "+vector.length+" "+msg("· Норма")+" "+Math.hypot(...vector).toFixed(4);
        }else if(op==='llm.responses'){
          if(data.status==='incomplete')$('answerState').textContent=data.incomplete_details?.reason==='max_output_tokens'?
            msg("Увеличьте лимит токенов для полного ответа."):msg("Модель прервала ответ.");
          $('answer').textContent=data.output.filter(i=>i.type==='message')
            .flatMap(i=>i.content).map(p=>p.text||p.refusal).join('');
        }else{
          $('answer').textContent=choice?.message?.content||
            (choice?.finish_reason==='length'?msg("Лимит исчерпан. Увеличьте число токенов."):msg("Нет текста ответа."));
        }
        const countIn=usage?.prompt_tokens??usage?.input_tokens, countOut=usage?.completion_tokens??usage?.output_tokens;
        const counts=[countIn!=null?msg("Вход")+" "+countIn:'',countOut!=null?msg("Выход")+" "+countOut:''].filter(Boolean);
        $('usage').textContent=[counts.join(' · '),res.headers.get('X-Request-ID')].filter(Boolean).join('\n');
        $('response').scrollIntoView({block:'nearest'});
      }catch{
        $('response').hidden=true;
        feedback(controller.signal.aborted?msg("Ожидание остановлено."):msg("Не удалось получить ответ от шлюза."));
      }finally{
        clearTimeout(timer);
        stop.hidden=true;
        refresh(true);
      }
    });
  setupDataKey(key);
  function showFiles(items){
    attachments=items;
    $('prompt').required=!items.length;
    $('response').hidden=true;
    $('sendOutside').checked=false;
    $('attach').removeAttribute('aria-invalid');
    feedback('');
    $('attachments').innerHTML=items.map(({file},i)=>
      '<div class="row"><span>'+esc(file.name)+'</span><small class="help">'+number(Math.ceil(file.size/1024))+' '+msg("КиБ")+
      '</small><button type="button" class="square" data-remove="'+i+'" aria-label="'+msg("Удалить")+' '+esc(file.name)+'">'+icon('close')+'</button></div>').join('');
  }
  $('attach').onclick=()=>$('chatFiles').click();
  $('attachments').onclick=e=>{
    const button=e.target.closest('button');
    if(!button)return;
    showFiles(attachments.filter((_,i)=>i!==Number(button.dataset.remove)));
    $('attach').focus();
  };
  $('chatFiles').onchange=e=>{
    const files=[...e.target.files];
    e.target.value='';
    if(!files.length)return;
    const items=[...attachments];
    for(const file of files){
      const ext=file.name.toLowerCase().split('.').pop();
      const type=fileTypes.find(t=>t.extensions.includes(ext));
      if(!type||!file.size)return feedback(msg("Выберите непустой файл поддерживаемого формата."),$('attach'));
      items.push({file,kind:type.kind,ext});
    }
    const candidates=eligible(items);
    if(!candidates.length)return feedback(msg("Нет узла, который принимает все эти вложения."),$('attach'));
    if(items.reduce((n,a)=>n+4*Math.ceil(a.file.size/3),0)>=budget(candidates))
      return feedback(msg("Файл слишком большой для выбранного узла."),$('attach'));
    showFiles(items);
    $('attachments').scrollIntoView({block:'nearest'});
  };
  const cancel=$('cancel');
  cancel.insertAdjacentHTML('beforebegin',"<button type=\"button\" class=\"secondary bad\" hidden id=\"abortChat\">"+msg("Остановить")+"</button>");
  function settings(force) {
    const id=$('chatModel').value;
    const op=$('apiMode').value, embed=op==='text.embed', selected=find(id);
    const offers=routesFor(op).get(id).offers;
    $('response').hidden=true;
    $('answer').textContent=$('usage').textContent='';
    $('modelHint').hidden=op==='llm.chat';
    $('modelHint').textContent=embed?msg("Отпечаток ·")+" "+short(selected.output_fingerprint):
      msg("Без истории. Шлюз передаёт store=false.");
    $('tokens').closest('.numeric').hidden=$('tokens').disabled=embed;
    $('dimensionRow').hidden=!embed;
    $('dimension').value=embed?offers[0].dimensions:'';
    $('prompt').placeholder=embed?msg("Введите текст для векторизации…"):msg("Введите сообщение для модели…");
    if(force){
      const ids=[...new Set(offers.map(o=>o.node))];
      $('deployment').innerHTML=options([['',msg("Авто")],...ids.map(n=>[n,nodeLabel(n)])]);
    }
    const available=offers.filter(o=>!$('deployment').value||o.node===$('deployment').value);
    fileOffers=op==='llm.chat'?available:[];
    fileTypes=chatFileTypes(fileOffers.flatMap(o=>o.features));
    $('chatMedia').hidden=!fileTypes.length;
    $('fileTypes').textContent=fileTypes.map(t=>t.label).join(' · ');
    $('chatFiles').accept=fileTypes.flatMap(t=>t.extensions.map(ext=>'.'+ext)).join(',');
    showFiles([]);
    const external=[...new Set(available.filter(o=>o.external).map(o=>o.provider))];
    $('chatExternal').hidden=!external.length;
    $('sendOutside').required=external.length>0&&available.every(o=>o.external);
    $('sendOutside').checked=false;
    $('chatDestination').textContent=msg("Запрос, вложения и IP клиента могут получить")+" "+external.join(', ')+'.';
    const hints=$('chatHints');
    $('dataKey').oninput=()=>{
      const id=expectedKey||secretFrom($('dataKey').value).split('.')[0];
      hints.textContent=embed?'':tokenAdvice(available,snapshot.keys.find(k=>k.id===id),selected);
      hints.hidden=!hints.textContent;
    };
    $('dataKey').oninput();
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
    try {await navigator.clipboard.writeText(text);button.textContent=msg("Скопировано")}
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
  const button=document.createElement(inline?'details':'button');
  if(inline){
    button.innerHTML='<summary>'+msg("Как подключиться")+'</summary>';
    $('issuedNext').append(button);
    button.ontoggle=()=>{if(button.open&&!button.querySelector('input'))build()};
  }else{
    button.className='ui-button secondary';
    button.textContent=msg("Как подключиться");
    button.onclick=build;
    $('detail').append(button);
  }
  function build(){
    const policy=item.policy;
    const rows=snapshot.models.flatMap(m=>
      m.offers.filter(o=>allowedBy(policy,m,o)).map(o=>
        [m.aliases[0]||m.id,o.operation,o.provider,o.external||!o.processing_chain_private?msg("внешняя обработка"):msg("частная обработка"),
          generatesText(o)?nodeLabel(o.node)+' · '+tokenSummary(o):''].filter(Boolean).join(' · ')));
    const limits=item.limits||{};
    const text=[...(policy.gateway?[msg('Для другого ZATO')]:[]),...new Set(rows),
      ...(limits.parallel?[msg("Одновременно у клиента —")+" "+limits.parallel]:[]),
      ...(limits.output?[msg("Предел ответа Chat и Responses —")+" "+limits.output+" "+msg("токенов")]:[]),
      msg("Параллельных запросов ключа —")+" "+policy.max_inflight,
      item.expires?msg("До")+" "+new Date(item.expires*1000).toLocaleString(uiLocale,{timeZoneName:'short'}):msg("Без срока"),
      policy.allow_fallbacks?msg("Резерв по запросу"):msg("Резерв выключен"),msg("Узел получает IP клиента."),
      msg("Перед подключением проверьте фактические лимиты в /api/v1/catalog.")].join('\n');
    const card=document.createElement('div');
    card.className='formGroup';
    card.innerHTML="<label>"+msg("Адрес входа для клиента")+"<input class=\"ui-control\" id=\"entry\" type=\"url\" placeholder=\"HTTPS\"></label>"+
      "<p>"+msg("Ключ передайте отдельно.")+"</p><pre class=\"reply\">"+esc(text)+'</pre><p role="alert" id="entryError"></p>';
    if(policy.gateway)card.insertAdjacentHTML('beforeend','<label>'+msg("Контакт для связи")+
      '<input id="offerOwner" maxlength="128" placeholder="'+msg("Необязательно")+'"></label>');
    if(inline)button.append(card);
    else {show(msg("Как подключиться"),'');$('detail').append(card)}
    const input=$('entry');
    input.oninput=()=>{
      card.querySelectorAll('button,textarea').forEach(el=>el.remove());
      try{
        const url=new URL(input.value);
        if(url.protocol!=='https:'||url.password||url.username||url.search||url.hash||url.pathname!=='/')throw Error();
        $('entryError').textContent='';
        copyText(msg("Скопировать без ключа"),url.origin+'/v1\n'+text,card);
        if(policy.gateway){
          card.insertAdjacentHTML('beforeend','<button class="ui-button secondary" type="button" id="exportOffer">'+
            icon('download')+msg("Скачать карточку ZATO без ключа")+'</button>');
          $('exportOffer').onclick=()=>{
            const rows=snapshot.models.flatMap(m=>m.offers.filter(o=>allowedBy(policy,m,o))
              .map(o=>({model:m.id,operation:o.operation,private:!o.external&&o.processing_chain_private})));
            const models=[...new Map(rows.map(r=>[routeKey(r),r])).values()];
            const c={kind:'zato',node:'peer',origin:url.origin,owner:$('offerOwner').value.trim(),
              slots:Math.min(64,policy.max_inflight,limits.parallel||64),external:models.some(r=>!r.private),
              offer:{version:1,expires_at:item.expires??null,models}};
            const blob=new Blob([JSON.stringify(c,null,2)],{type:'application/json'});
            if(blob.size>offerSize||!validOffer(c)){
              $('entryError').textContent=msg("Проверьте срок, контакт и список доступных моделей.");
              return;
            }
            const link=document.createElement('a');
            link.href=URL.createObjectURL(blob);
            link.download='zato-offer.json';
            link.click();
            setTimeout(()=>URL.revokeObjectURL(link.href),1000);
          };
        }
      }catch{$('entryError').textContent=msg("Укажите HTTPS-адрес без пути, пароля и параметров.")}
    };
    if(snapshot.guest_origin){
      input.value=snapshot.guest_origin;
      input.oninput();
    }else input.focus();
  }
}
function requestTools(r) {
  const u=r.usage;
  if(u.prompt_tokens>0 && Number.isFinite(u.input_cache_read)&&u.input_cache_read>=0&&u.input_cache_read<=u.prompt_tokens){
    const share=u.input_cache_read/u.prompt_tokens;
    $('detail').insertAdjacentHTML('beforeend',"<label>"+msg("Кеш ·")+" "+(share*100).toFixed(1)+msg("% входа")+
      '<progress class="ui-cache" value="'+share+'" max="1"></progress>'+
      "<small>"+msg("Остальной вход ·")+" "+(u.prompt_tokens-u.input_cache_read)+" "+msg("токенов")+"</small></label>");
  }
  if(r.context_chars){
    const c=r.context_chars;
    const label=document.createElement('p');
    label.textContent=msg("Состав входа в символах · инструкции")+" "+c.instructions+" "+msg("· сообщения")+" "+c.messages;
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
      return '<p>'+code(model)+" "+msg("· ошибок")+" "+group.filter(x=>x.outcome!=='ok').length+
        " "+msg("· вход")+" "+sum('prompt_tokens')+" "+msg("· выход")+" "+sum('completion_tokens')+" "+msg("· кеш")+" "+sum('input_cache_read')+'</p>';
    });
    $('detail').insertAdjacentHTML('beforeend',"<div class=\"inset\"><h3>"+msg("Задача ·")+" "+rows.length+" "+msg("выз.")+"</h3>"+code(r.task_id)+
      summary.join('')+"<small>"+msg("Только последние 50 запросов шлюза. В скобках — покрытие.")+"</small></div>");
  }
  copyText(msg("Скопировать квитанцию"),[r.id,...(r.trace_id&&r.trace_id!==r.id?['trace '+r.trace_id]:[]),new Date(r.at).toISOString(),r.model||'—',r.outcome,'r'+r.revision].join(' · '));
}
function nodeModels(node,models,list) {
  const revision=snapshot.config.revision;
  const entries=list.querySelector('dd');
  if(!models.length)entries.textContent='—';
  for(const model of models){
    const row=document.createElement('div');
    const tips=model.offers.filter(o=>o.node===node.id&&generatesText(o))
      .map(o=>'<small class="help">'+textOperations[o.operation][0]+' · '+esc(tokenSummary(o))+'</small>').join('');
    row.innerHTML=tips?'<div class="modelHints">'+code(model.id)+tips+'</div>':code(model.id);
    entries.append(row);
    const offer=model.offers.find(o=>o.node===node.id&&isChat(o));
    if(snapshot.stand||!offer)continue;
    const button=document.createElement('button');
    button.type='button';
    button.className='ui-button ghost sm';
    button.innerHTML=icon('pulse')+msg("Проверить");
    button.setAttribute('aria-label',msg("Проверить")+" "+model.id);
    button.onclick=()=>{
      const rows=snapshot.requests.filter(r=>r.node===node.id&&r.operation==='check.chat'&&r.model===model.id);
      const history=rows.slice(0,5).map(r=>'<p>'+esc(time(r.at))+' · '+esc(r.check_mode)+' · '+esc(r.outcome)+'</p>').join('');
      form(msg("Проверить модель"),'pulse','<div class="inset">'+code(node.id+' · '+model.id)+history+'</div>'+
        "<p>"+msg("Один запрос «Reply with pong.» до 16 токенов, без резерва.")+" "+
        (node.external?msg("Внешний провайдер может списать плату."):msg("Частный узел."))+'</p>'+
        '<label>'+msg("Проверить")+'<select id="probeCase">'+options([['basic',msg("Базовый запрос")],['unicode','Unicode'],
          ...(offer.parameters.includes('tools')?[['tools','tools']]:[]),
          ...(offer.parameters.includes('reasoning_effort')?[['reasoning','reasoning_effort · none']]:[])],'basic')+'</select></label>'+
        (offer.features.includes('sse')?"<label class=\"switchRow\"><input id=\"probeSSE\" type=\"checkbox\"><span>"+msg("Проверить SSE")+"</span></label>":''),
        msg("Отправить тест"),async()=>{
          const data=await api(admin+'check-model',{case:$('probeCase').value,node:node.id,model:model.id,stream:!!$('probeSSE')?.checked,external:node.external},revision);
          await complete(data.outcome==='ok'?msg("Модель ответила, ID совпал"):msg("Проверка не пройдена ·")+" "+data.outcome);
        });
    };
    (models.length===1?list.querySelector('dt'):row).append(button);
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
    msg("Модели провайдера")+(node.discovery.changes?' · '+node.discovery.changes:'')+'</button>';
}
function inventory(node,initial='view',resume=null){
  const revision=snapshot.config.revision;
  const query=(action,body={})=>api(admin+'discovery',{node:node.id,action,...body},revision);
  const modes=[['manual',msg("Вручную")],['notify',msg("Сообщать")]];
  if(node.kind!=='zato'&&!node.external&&(node.discovery.mode==='auto'||snapshot.models.some(m=>m.offers.some(o=>o.node===node.id&&isChat(o)))))modes.push(['auto',msg("Авто")]);
  const hints=node.discovery.monitor_only?{
    manual:msg("Сверка по кнопке. Список для справки, маршруты не меняются."),
    notify:msg("Сверка каждые 5 минут. Изменения видны в списке узлов. Маршруты не меняются.")
  }:{
    manual:msg("Сверка по кнопке. Запросы к исчезнувшей модели возобновятся, когда сверка подтвердит её возврат."),
    notify:msg("Сверка каждые 5 минут. Изменения видны в списке узлов. Исчезнувшие модели перестают получать запросы."),
    auto:msg("Каждые 5 минут. Новая ревизия Chat с тем же именем заменит прежнюю только после тестов. Новые модели подключаются вручную.")
  };
  let mode=node.discovery.mode;
  form(msg("Модели провайдера"),'box',
    '<div class="detailAction">'+code(nodeLabel(node.id))+'<button type="button" id="scanModels" class="secondary">'+icon('reload')+msg("Сверить")+"</button></div>"+
    "<p class=\"help\" role=\"status\" id=\"scanInfo\">"+msg("Загружаем каталог…")+"</p>"+
    (node.discovery.updated?'<div class="inset">'+state(msg("Обновлено автоматически"),'ok')+inventoryName(node.discovery.updated)+'</div>':'')+
    '<div id="inventoryList" class="formGroup"></div>'+
    "<div class=\"formGroup\"><strong>"+msg("Сверка каталога")+"</strong><vetka-segments id=\"syncMode\" aria-label=\""+msg("Сверка каталога")+"\">"+
    modes.map(([key,label])=>'<button type="button" value="'+key+'" aria-pressed="'+(mode===key)+'">'+label+'</button>').join('')+
    '</vetka-segments><p class="help" id="modeHint">'+hints[mode]+'</p></div>',
    msg("Сохранить режим"),async()=>{
      if(mode!==node.discovery.mode)await query('mode',{mode});
      await complete(msg("Режим сверки сохранён"));
    });
  const list=$('inventoryList'), info=$('scanInfo'), scan=$('scanModels');
  const submit=$('submit');
  submit.disabled=true;
  $('cancel').textContent=msg("Закрыть");
  $('syncMode').addEventListener('select-option',e=>{
    mode=e.detail;
    $('modeHint').textContent=hints[mode];
    submit.disabled=mode===node.discovery.mode;
    list.querySelectorAll('button').forEach(b=>b.disabled=!submit.disabled);
  });
  const labels={unknown:msg("Не сверяли"),active:msg("Подключена"),disabled:msg("Отключена"),linked:msg("Подключена"),new:msg("Новая"),missing:msg("Нет у провайдера"),changed:msg("Новая ревизия")};
  async function load(action){
    scan.disabled=true;
    info.textContent=action==='scan'?msg("Запрашиваем список у провайдера…"):msg("Загружаем каталог…");
    try{
      const {rows,summary,history}=await query(action);
      if(action==='scan'&&snapshot)refresh(true);
      if(!list.isConnected)return;
      const date=summary.checked?new Date(summary.checked*1000).toLocaleString(uiLocale):'';
      info.textContent=(summary.error==='catalog'?msg("Каталог недоступен. Последние данные сохранены.")+" ":
        summary.error==='check'?msg("Автообновление не прошло проверку.")+" ":'')+
        (date?msg("Сверка ·")+" "+date:msg("Нажмите «Сверить», чтобы запросить список моделей."));
      const speech=snapshot.models.find(m=>m.offers.some(o=>o.node===node.id&&
        o.operation==='audio.transcribe'&&isApp(o)&&canDiarize(o)));
      const render=(filter='')=>{
        const found=rows.filter(r=>(r.id+' '+(r.next||'')).toLowerCase().includes(filter));
        const markup=found.slice(0,40).map((r,i)=>{
          const selectable=r.status==='changed';
          const manual=r.status==='new'&&!r.profiles?.length;
          const connect=['new','linked'].includes(r.status)&&r.profiles?.length?
            '<button type="button" class="ui-button secondary" data-link="'+i+'">'+
              (r.status==='linked'?msg("Подключить здесь"):msg("Подключить"))+'</button>':'';
          let hint=r.linked?'<small>'+msg("Уже подключена на узле")+' '+code(r.linked.node)+' · '+code(r.linked.model)+'</small>':'';
          if(r.token_hints?.context||r.token_hints?.output)hint+='<small>'+esc(tokenSummary(r))+'</small>';
          if(r.peer)hint=peerDetails(r);
          if(manual&&!r.peer){
            const reason=r.audio?msg("Для анализа речи нужен частный узел."):
              msg("ZATO пока не поддерживает этот тип запроса.");
            hint='<small>'+reason+'</small>';
          }
          if(r.status==='new'&&r.audio==='diarization'&&speech)hint+='<button type="button" class="ui-button secondary" data-diarize>'+
            msg("Распознать с разделением по говорящим")+'</button>';
          const action=selectable&&r.chat?'<button type="button" class="ui-button secondary" data-check="'+i+"\">"+msg("Проверить")+" "+(r.status==='new'?'Chat':msg("ревизию"))+'</button>':'';
          const vectors=selectable&&r.vectors?'<button type="button" class="ui-button secondary" data-vectors="'+i+"\">"+msg("Проверить векторы")+"</button>":'';
          const label=r.status==='disabled'?msg("Подключить"):msg("Отключить");
          const toggle=r.connected||['active','unknown','missing','changed','disabled'].includes(r.status)?
            '<button type="button" class="ui-button secondary" data-model-toggle="'+i+'" aria-label="'+label+' '+esc(r.id)+'">'+label+'</button>':'';
          return '<div class="inset"><div class="detailAction">'+state(manual?msg("Только в каталоге"):labels[r.status],['active','linked'].includes(r.status)?'ok':manual||['unknown','disabled'].includes(r.status)?'':'warn')+connect+action+vectors+toggle+'</div>'+
            inventoryName(r.next||r.id)+hint+(r.next?"<small>"+msg("Было ·")+" "+esc(short(r.id))+'</small>':'')+
            (r.status==='missing'&&r.gated?"<small>"+msg("Запросы остановлены. После возврата модели выполните сверку.")+"</small>":'')+'</div>';
        }).join('');
        $('inventoryRows').innerHTML=markup||"<p class=\"help\">"+msg("Нет совпадений")+"</p>";
        $('inventoryRows').querySelectorAll('button').forEach(b=>{
          b.disabled=mode!==node.discovery.mode;
          if(b.hasAttribute('data-model-toggle')){
            const row=found[Number(b.dataset.modelToggle)];
            b.onclick=()=>toggleModel(row,b);
            return;
          }
          if(b.hasAttribute('data-diarize')){
            b.onclick=()=>{
              openAppForm(speech,'audio.transcribe');
              $('deployment').value=node.id;
              $('deployment').onchange();
              $('diarize').checked=true;
              $('cancel').textContent=msg("Назад");
              $('cancel').onclick=()=>inventory(node);
            };
            return;
          }
          if(b.hasAttribute('data-link')){
            b.onclick=async()=>{
              const row=found[Number(b.dataset.link)],card={node:node.id,external:node.external};
              if(!row.peer)return chooseModel(card,[row],revision,()=>inventory(node));
              try{
                const catalog=await api(admin+'connect',card,revision);
                if(list.isConnected)peerModels(card,catalog,revision,()=>inventory(node),row.id);
              }catch{if(list.isConnected)feedback(msg("Не удалось получить каталог ZATO."))}
            };
            return;
          }
          b.onclick=()=>check(found[Number(b.dataset.check??b.dataset.vectors)],b.hasAttribute("data-vectors"));
        });
        $('inventoryCount').textContent=found.length>40?msg("Первые 40 из")+" "+found.length+msg(". Уточните поиск."):'';
        if(resume){
          const index=found.findIndex(r=>r.id===resume.id);
          list.querySelector('[data-model-toggle="'+index+'"]')?.focus();
          resume=null;
        }
      };
      list.innerHTML=changeHistory(history)+
        (rows.length>6?"<input id=\"inventorySearch\" type=\"search\" class=\"ui-control\" aria-label=\""+msg("Поиск модели")+"\" placeholder=\""+msg("Найти модель")+"\">":'')+
        '<div class="formGroup" id="inventoryRows"></div><small id="inventoryCount"></small>';
      const more=$('moreEvents');
      if(more){
        let count=6;
        more.onclick=()=>{
          more.previousElementSibling.insertAdjacentHTML('beforeend',eventRows(history.slice(count,count+6)));
          count+=6;
          if(count>=history.length)more.remove();
        };
      }
      const search=$('inventorySearch');
      if(search){
        search.value=resume?.filter||'';
        search.oninput=()=>render(search.value.trim().toLowerCase());
      }
      render(search?.value.trim().toLowerCase());
    }catch(error){
      if(list.isConnected)info.textContent=error.message==='412'?msg("Конфигурация изменилась. Откройте узел заново."):msg("Сверка недоступна. Проверьте состояние узла и повторите.");
    }finally{scan.disabled=false}
  }
  async function toggleModel(row,button){
    const id=row.id,enabled=row.status==='disabled',filter=$('inventorySearch')?.value;
    const back=()=>{
      const current=snapshot?.nodes.find(n=>n.id===node.id);
      if(current?.discovery)inventory(current,'view',{id,filter});
      else closePanel();
    };
    button.disabled=true;
    button.setAttribute('aria-busy','true');
    feedback('');
    try{
      const {digest}=await query('model',{id,enabled});
      const next=await api(admin+'console/inspect',{digest});
      if(!button.isConnected||mode!==node.discovery.mode)return;
      if(next.impact.revision!==revision)throw Error('412');
      reviewPackage(revision,digest,next,null,node.id,{id,enabled,back});
    }catch(error){
      if(button.isConnected)feedback(error.message==='412'?msg("Конфигурация изменилась. Откройте узел заново."):
        msg("Шлюз не подтвердил операцию. Обновите данные перед повтором."));
    }finally{
      button.disabled=mode!==node.discovery.mode;
      button.removeAttribute('aria-busy');
    }
  }
  function check(row,vectors){
    const id=row.next||row.id;
    form(msg("Проверить модель"),'pulse','<div class="inset">'+code(node.id)+code(id)+'</div>'+
      (vectors?"<p>"+msg("Проверим размерность, одиночный текст и пакет в float и base64. Будет создана отдельная модель. Для неё нужен новый индекс.")+"</p>"+
      "<label class=\"switchRow\"><input type=\"checkbox\" required><span>"+msg("Создать отдельное пространство векторов")+"</span></label>":
      "<p>"+msg("Шлюз отправит короткие тестовые запросы «Reply with pong.» и сверит формат ответа и ID модели.")+"</p>"+
      '<p>'+(row.next?msg("Проверим все подключённые режимы этой модели. Публичное имя сохранится."):msg("Проверим Chat по профилю этого узла. Для доступа потребуется выдать права."))+'</p>')+
      (node.external?"<label class=\"switchRow\"><input type=\"checkbox\" required><span>"+msg("Разрешаю запросы внешнему провайдеру. Возможна оплата.")+"</span></label>":'')+
      "<p class=\"help\">"+msg("Изменения вступят в силу только после применения пакета.")+"</p>",
      msg("Проверить"),async()=>{
        try{
          const started=performance.now();
          const {digest}=await query('prepare',{id,vectors,external:node.external});
          const elapsed_ms=Math.round(performance.now()-started);
          const next=await api(admin+'console/inspect',{digest});
          if(!$('panel').hidden)reviewPackage(revision,digest,{...next,elapsed_ms},null,node.id);
        }catch(error){
          if(error.message==='412')throw error;
          feedback(error.message==='503'?msg("Узел занят или отключён. Повторите позже."):msg("Модель не прошла проверку каталога, ID или формата ответа. Активная конфигурация сохранена."));
        }
      });
    $('cancel').textContent=msg("Назад");
    $('cancel').onclick=()=>inventory(node);
  }
  scan.onclick=()=>load('scan');
  load(initial);
}

function changeHistory(events){
  if(events===null)return '<small>'+msg("История сверок недоступна")+'</small>';
  if(!events?.length)return '';
  return '<details class="inset"><summary>'+msg("История каталога")+' · '+events.length+
    '</summary><div class="timeline">'+eventRows(events.slice(0,6))+'</div>'+
    (events.length>6?'<button type="button" class="secondary" id="moreEvents">'+msg("Показать ещё")+'</button>':'')+'</details>';
}
function eventRows(events){
  const labels={added:msg("Появилась"),removed:msg("Исчезла"),changed:msg('Новая ревизия')};
  return events.map(e=>'<div><small>'+esc(new Date(e.at).toLocaleString(uiLocale))+
    ' · '+labels[e.kind]+'</small>'+code(e.model)+(e.previous?'<small>'+msg('Было ·')+' '+esc(e.previous)+'</small>':'')+'</div>').join('');
}
function scheduleLabel(w){
  return w.days.map(i=>weekDays()[i]).join(', ')+' · '+w.start+':00–'+w.end+':00 UTC'+
    (w.until?' · '+msg('До')+' '+new Date(w.until*1000).toLocaleString(uiLocale,{timeZone:'UTC'})+' UTC':'');
}
const offerSize=128*1024;
function routeKey(r){return [r.model,r.operation,r.private].join(' ')}
function validOffer(c){
  const o=c.offer;
  return c.kind==='zato'&&c.node==='peer'&&Number.isInteger(c.slots)&&
    c.origin.length<=512&&c.origin.startsWith('https://')&&new URL(c.origin).origin===c.origin&&
    typeof c.owner==='string'&&c.owner.length<=128&&!/[\x00-\x1f]|zk_|op_/i.test(c.owner)&&
    !Object.hasOwn(c,'window')&&o?.version===1&&Object.keys(o).length===3&&
    (o.expires_at===null||Number.isSafeInteger(o.expires_at)&&o.expires_at*1000>Date.now()&&o.expires_at<=253402300799)&&
    Array.isArray(o.models)&&o.models.length>0&&o.models.every(r=>Object.keys(r).length===3&&
      typeof r.model==='string'&&/^[a-zA-Z0-9][a-zA-Z0-9_./:@+-]{0,255}$/.test(r.model)&&
      typeof r.operation==='string'&&/^[a-z][a-z0-9_.-]{0,63}$/.test(r.operation)&&typeof r.private==='boolean')&&
    new Set(o.models.map(routeKey)).size===o.models.length&&c.external===o.models.some(r=>!r.private);
}
function matchesOffer(offer,catalog){
  const actual=new Set(catalog.models.flatMap(m=>m.capabilities.map(o=>routeKey({...o,model:m.id}))));
  return actual.size===offer.models.length&&offer.models.every(r=>actual.has(routeKey(r)));
}
function addServer(values={}){
  const offer=values.offer;
  const revision=snapshot.config.revision;
  let kind=values.kind||'openai';
  const providers=new Map(snapshot.providers.map(p=>[p.id,p]));
  const selected=values.provider?(providers.has(values.provider)?'reuse:'+values.provider:'new'):'';
  const w=values.window;
  const hours=Array.from({length:25},(_,i)=>[i,String(i).padStart(2,'0')+':00']);
  form(msg('Подключить узел'),'server',
    '<div class="detailAction"><button type="button" class="secondary" id="importCard">'+icon('file')+msg("Из карточки")+'</button>'+
    '<input type="file" id="cardFile" accept=".json" hidden><button type="button" class="secondary" id="staged">'+msg("Готовый пакет")+'</button></div>'+
    '<div class="formGroup"><strong>'+msg("Тип узла")+'</strong><vetka-segments id="serverKind" aria-label="'+msg('Тип узла')+'">'+
      ['openai','zato'].map(k=>'<button type="button" value="'+k+'" aria-pressed="'+(kind===k)+'">'+
         (k==='zato'?'ZATO':'OpenAI Compatible')+'</button>').join('')+'</vetka-segments></div>'+
    '<label>'+msg("Адрес API")+'<input id="serverUrl" autofocus required type="url" maxlength="512" placeholder="http://127.0.0.1:11434/v1" value="'+esc(values.origin||'')+'"></label>'+
    (offer?'<details class="inset"><summary>'+msg("Модели и операции")+' · '+offer.models.length+' · '+
      (offer.expires_at?msg("До")+' '+new Date(offer.expires_at*1000).toLocaleString(uiLocale):msg("Без срока"))+
      '</summary>'+offer.models.map(r=>'<p>'+esc(r.model)+' · '+esc(r.operation)+' · '+
        (r.private?msg("частная обработка"):msg("внешняя обработка"))+'</p>').join('')+'</details>'+
      '<label class="switchRow"><input type="checkbox" id="trustOffer" required><span>'+
      msg("Я проверил адрес и разрешаю отправить ключ этому ZATO.")+'</span></label>':'')+
    '<label><span id="serverKeyLabel"></span><input id="serverKey" type="password" maxlength="4096" autocomplete="new-password" placeholder="'+msg('Необязательно')+'"><small id="serverKeyHelp" hidden></small></label>'+
    '<label>'+msg("Имя узла")+'<input id="serverId" required maxlength="64" placeholder="office" value="'+esc(values.node||'')+'"></label>'+
    '<label>'+msg("Где обрабатываются данные")+'<select id="serverPolicy">'+options([['private',msg('Частная сеть')],['external',msg("Внешний провайдер · HTTPS")]],values.external?'external':'private')+'</select></label>'+
    '<details class="inset" id="providerSettings"'+(selected||values.owner?' open':'')+'><summary>'+msg("Дополнительно")+'</summary>'+
    '<div class="formGroup"><label>'+msg("Провайдер")+'<select id="serverProvider">'+options([
      ['',msg("Автоматически по имени узла")],['new',msg("Новый провайдер")],
      ...Array.from(providers,([id,n])=>['reuse:'+id,id+' · '+(n.external?msg("Внешний"):msg("Частный"))])
    ],selected)+'</select><small>'+msg("Провайдер задаёт границы доступа ключей. Выберите существующего, если узлы принадлежат одному владельцу.")+'</small></label>'+
    '<label hidden>'+msg("ID провайдера")+'<input id="providerId" maxlength="64" placeholder="home" value="'+esc(selected==='new'?values.provider:'')+'"></label>'+
    '<label>'+msg("Владелец")+'<input id="serverOwner" maxlength="128" value="'+esc(values.owner||'')+'" placeholder="'+msg('Необязательно')+'"></label></div></details>'+
    '<details class="inset" id="limits"'+(w||values.slots>1?' open':'')+'><summary>'+msg("Лимит и расписание")+'</summary>'+
    stepper('slots',msg('Параллельность'),values.slots||1,64)+
    '<label class="switchRow"><input type="checkbox" role="switch" id="scheduled"'+(w?' checked':'')+'><span>'+msg("Ограничить время доступа")+'</span></label>'+
    '<div class="formGroup" id="hours"><fieldset><legend>'+msg("Дни недели · UTC")+'</legend><div class="days">'+
    dayInputs(w?.days)+'</div></fieldset>'+
    '<div class="fields"><label>'+msg("Начало")+'<select id="startHour">'+options(hours.slice(0,24),w?.start??0)+'</select></label>'+
    '<label>'+msg("Конец")+'<select id="endHour">'+options(hours.slice(1),w?.end??24)+'</select></label></div>'+
    '<label>'+msg("Доступ до · UTC")+'<input type="datetime-local" id="expiresAt" value="'+(w?.until?new Date(w.until*1000).toISOString().slice(0,16):'')+'"></label></div></details>'+
    '<p class="help">'+msg("Проверьте адрес. Ключ будет отправлен этому серверу для получения списка моделей.")+'</p>',
    msg("Получить модели"),async()=>{
      const node=$('serverId').value.trim(),origin=$('serverUrl').value.trim(),key=$('serverKey').value.trim();
      if(!/^[a-z][a-z0-9._-]{0,63}$/.test(node))return feedback(msg("Начните со строчной латинской буквы. Допустимы a–z, цифры, точка, дефис и подчёркивание."),$('serverId'));
      const choice=$('serverProvider').value;
      if(snapshot.nodes.some(n=>n.id===node)||(!choice&&providers.has(node))||snapshot.groups.some(g=>g.id===node))return feedback(msg("Имя уже занято. Выберите другое."),$('serverId'));
      if(!/^https?:\/\/[^/?#@\s]+(?:\/v1)?\/?$/.test(origin))return feedback(msg("Укажите адрес без пароля и параметров, с /v1 или без него."),$('serverUrl'));
      const external=$('serverPolicy').value==='external';
      if(external&&kind!=='zato'&&!origin.startsWith('https://'))return feedback(msg("Для внешнего сервера нужен HTTPS."),$('serverUrl'));
      if(!validNodeKey(kind,key,external))return feedback(keyHint(kind),$('serverKey'));
      const card={kind,node,origin,key,external,slots:$('slots').valueAsNumber};
      if(choice==='new'){
        card.provider=$('providerId').value.trim();
        if(!/^[a-z][a-z0-9._-]{0,63}$/.test(card.provider))return providerError(msg("Начните со строчной латинской буквы. Допустимы a–z, цифры, точка, дефис и подчёркивание."),$('providerId'));
        if(providers.has(card.provider))return providerError(msg("Имя уже занято. Выберите другое."),$('providerId'));
      }else if(choice){
        card.provider=choice.slice(6);
        if(providers.get(card.provider).external!==external)return providerError();
      }
      if(!choice.startsWith('reuse:')&&$('serverOwner').value.trim())card.owner=$('serverOwner').value.trim();
      if($('scheduled').checked){
        const days=[...document.querySelectorAll('.days input:checked')].map(el=>Number(el.value));
        const start=Number($('startHour').value),end=Number($('endHour').value);
        const until=$('expiresAt').value?Date.parse($('expiresAt').value+'Z')/1000:null;
        if(!days.length||start>=end||until!==null&&until<=Date.now()/1000){
          $('limits').open=true;
          return feedback(msg("Выберите дни, время начала раньше конца и срок в будущем."));
        }
        card.window={days,start,end,until};
      }
      try{
        if(offer&&(kind!=='zato'||origin!==values.origin||!$('trustOffer').checked||!validOffer(values)))
          return feedback(msg("Проверьте адрес и срок действия карточки."),$('trustOffer'));
        const catalog=await api(admin+'connect',card,revision);
        if(offer&&!matchesOffer(offer,catalog))
          return feedback(msg("Каталог или режим обработки изменился. Запросите новую карточку."));
        if(kind==='zato')return peerModels(card,catalog,revision,()=>addServer(offer?values:card));
        const {models}=catalog;
        if(!models.some(m=>m.profiles.length))return feedback(msg("Сервер ответил, но совместимых моделей нет."));
        chooseModel(card,models,revision,()=>addServer(card));
      }catch(e){
        if(e.message==='412')throw e;
        if(e.code==='provider_conflict')return providerError();
        if(nodeError(e))return feedback(nodeError(e),$('serverKey'));
        if(kind==='zato'&&e.message==='502')return feedback(msg("Не удалось получить каталог ZATO."));
        feedback(e.message==='400'?msg("Проверьте адрес, тип сети и ключ. Для HTTP доступны loopback и Tailscale."):
          msg("Не удалось прочитать /v1/models. Проверьте доступ с узла ZATO и права ключа."));
      }
    });
  function providerError(message=msg("Выберите провайдера с тем же режимом обработки данных."),field=$('serverProvider')){
    $('providerSettings').open=true;
    feedback(message,field);
  }
  $('serverProvider').onchange=()=>{
    const choice=$('serverProvider').value;
    $('providerId').closest('label').hidden=choice!=='new';
    $('serverOwner').closest('label').hidden=choice.startsWith('reuse:');
  };
  $('serverProvider').onchange();
  function updateKind(){
    const peer=kind==='zato';
    $('serverPolicy').options[1].textContent=peer?msg('Разрешить внешнюю обработку'):msg("Внешний провайдер · HTTPS");
    $('serverKeyLabel').textContent=peer?msg('Ключ другого ZATO'):msg('Ключ провайдера');
    $('serverKeyHelp').textContent=keyHint('zato');
    $('serverKeyHelp').hidden=!peer;
    $('serverKey').placeholder=peer?'zk_…':msg('Необязательно');
    $('serverKey').required=peer;
    $('serverUrl').placeholder=peer?'http://127.0.0.1:8080':'http://127.0.0.1:11434/v1';
  }
  $('serverKind').addEventListener('select-option',e=>{
    kind=e.detail;
    $('serverKey').value='';
    $('serverKey').removeAttribute('aria-invalid');
    feedback('');
    updateKind();
  });
  updateKind();
  if(offer){
    $('serverUrl').readOnly=true;
    $('serverKind').querySelector('[value=openai]').disabled=true;
  }
  $('staged').onclick=()=>packageForm();
  $('serverKey').value=values.key||'';
  $('serverUrl').oninput=()=>{$('serverKey').value=''};
  $('scheduled').onchange=()=>{$('hours').hidden=!$('scheduled').checked};
  $('scheduled').onchange();
  $('importCard').onclick=()=>$('cardFile').click();
  $('cardFile').onchange=async e=>{
    const file=e.target.files[0];
    e.target.value='';
    if(!file)return;
    try{
      if(file.size>offerSize)throw Error();
      const c=JSON.parse(await file.text());
      if(!e.target.isConnected)return;
      if(!c||Object.keys(c).some(k=>!['node','origin','owner','window','external','slots','kind','offer'].includes(k))||
        c.kind!=null&&!['openai','zato'].includes(c.kind)||
        typeof c.origin!=='string'||typeof c.node!=='string'||typeof c.external!=='boolean'||
        c.owner!=null&&typeof c.owner!=='string'||c.slots!=null&&(!Number.isInteger(c.slots)||c.slots<1||c.slots>64))throw Error();
      if(Object.hasOwn(c,'offer')){
        if(!validOffer(c))return feedback(msg("Проверьте адрес и срок действия карточки."));
      }else if(file.size>8192)throw Error();
      const w=c.window;
      if(w&&Object.keys(w).some(k=>!['days','start','end','until'].includes(k)))throw Error();
      if(w!=null&&(!Array.isArray(w.days)||!w.days.length||!w.days.every(i=>Number.isInteger(i)&&i>=0&&i<7)||
        !Number.isInteger(w.start)||!Number.isInteger(w.end)||w.start<0||w.start>=w.end||w.end>24||
        w.until!=null&&(!Number.isSafeInteger(w.until)||w.until*1000<=Date.now()||w.until>253402300799)))throw Error();
      addServer(c);
    }catch{feedback(msg("Проверьте формат карточки JSON. В ней не должно быть ключа."))}
  };
}

function chooseModel(card,models,revision,back,single=false){
  const names={'audio.realtime':'Realtime','llm.chat':'Chat','text.embed':'Embeddings','decision.evaluate':'Decisions'};
  const list=models.filter(m=>m.profiles?.length);
  const valid=name=>/^[a-zA-Z0-9][a-zA-Z0-9_./:@+-]{0,255}$/.test(name);
  const providers=new Set(snapshot.nodes.map(n=>n.provider));
  const byName=new Map(snapshot.models.flatMap(m=>[m.id,...m.aliases].map(name=>[name,m])));
  const owner=name=>{
    const split=name.indexOf('/');
    return byName.get(name)||(split>0&&providers.has(name.slice(0,split))&&byName.get(name.slice(split+1)));
  };
  const format=msg("Начните с латинской буквы или цифры. Допустимы также _ . / : @ + -");
  const taken=msg("Имя уже занято. Выберите другое.");
  const audio=list.filter(m=>m.audio_info);
  const batch=audio.length>1||audio.some(m=>m.profiles.includes('audio.realtime'));
  function chooseAudio(){
    const choices=audio.map(({id,profiles,audio_info:info},i)=>{
      const name=(owner(id)?card.node+'/':'')+id;
      const operations=profiles.filter(op=>op.startsWith('audio.')&&op!=='audio.speak')
        .map(op=>names[op]||appTypes[op]?.label||op);
      const infoLine=[...operations,...(info.response_formats||[]),info.max_seconds&&info.max_seconds+' '+msg('с'),
        info.dimensions&&info.dimensions+'D'].filter(Boolean).join(' · ');
      return '<div class="inset"><label class="switchRow"><input type="checkbox" role="switch" checked data-audio="'+i+'">'+
        '<span>'+code(id)+'<small>'+esc(infoLine)+'</small></span></label>'+
        '<label'+(name===id?' hidden':'')+'>'+msg('Имя в ZATO')+'<input maxlength="256" id="audioName'+i+'" value="'+esc(name)+'"></label></div>';
    });
    form(msg("Аудиомодели"),'pulse',
      '<p class="help">'+msg("Проверим выбранные модели на двух секундах тишины и откроем тестовое соединение Realtime.")+'</p>'+
      choices.join('')+'<p role="status" id="progress" hidden>'+msg("Проверяем ответ сервера…")+'</p>',msg("Проверить"),async()=>{
        const audio_imports=[];
        for(const box of document.querySelectorAll('[data-audio]:checked')){
          const i=box.dataset.audio,field=$('audioName'+i),name=field.value.trim();
          if(!valid(name)||owner(name)||audio_imports.some(item=>item.public===name)){
            field.parentElement.hidden=false;
            return feedback(valid(name)?taken:format,field);
          }
          audio_imports.push({model:audio[i].id,public:name});
        }
        const progress=$('progress');
        progress.hidden=false;
        try{
          const probe=await api(admin+'connect',{...card,audio_imports},revision);
          const next=await api(admin+'console/inspect',{digest:probe.digest});
          if(progress.isConnected)reviewPackage(revision,probe.digest,next,{...probe,card});
        }catch(e){
          if(e.message==='412'||e.message==='409')throw e;
          feedback(e.code==='model_name_taken'?taken:msg("Проверка не прошла. Проверьте операцию, права ключа и формат ответа. Конфигурация не изменилась."));
        }finally{progress.hidden=true}
      });
    $('cancel').textContent=msg('Назад');
    $('cancel').onclick=()=>chooseModel(card,models,revision,back,true);
    for(const box of document.querySelectorAll('[data-audio]'))box.onchange=()=>{
      $('audioName'+box.dataset.audio).disabled=!box.checked;
      $('submit').disabled=!document.querySelector('[data-audio]:checked');
    };
  }
  if(batch&&!single&&audio.length===list.length)return chooseAudio();
  form(msg("Подключить модель"),'box',
    (batch?'<button type="button" class="secondary" id="audioBatch">'+icon('pulse')+msg("Аудиомодели")+' · '+audio.length+'</button>':'')+
    '<div class="detailAction">'+code(card.node)+state(card.external?msg('Внешний'):msg('Частный'),card.external?'warn':'ok')+'</div>'+
    (list.length>10?'<input type="search" class="ui-control" id="narrowModels" placeholder="'+msg('Найти модель')+'">':'')+
    '<label>'+msg('Модель')+'<select id="linkModel" required>'+options(list.map(r=>[r.id,r.id]))+'</select></label>'+
    '<label>'+msg('Операция')+'<select id="linkOperation"></select></label>'+
    '<label>'+msg("Имя в ZATO")+'<input id="publicModel" required maxlength="256"></label>'+
    '<label id="voiceRow" hidden>'+msg("Голос")+'<input id="probeVoice" maxlength="128" required disabled></label>'+
    '<label id="charsRow" hidden>'+msg("Лимит символов")+'<input id="probeChars" type="number" min="1" max="1048576" disabled></label>'+
    '<small id="nameHint" hidden></small>'+
    '<label class="switchRow" id="streamRow"><input id="linkStream" type="checkbox" checked role="switch"><span>'+msg("Проверить и включить поток SSE")+'</span></label>'+
    '<p class="help" id="linkHint"></p>'+
    (card.external?'<label class="switchRow"><input type="checkbox" required><span>'+msg('Разрешаю запросы внешнему провайдеру. Возможна оплата.')+'</span></label>':'')+
    (card.key?'<small>'+msg("После проверки ключ сохранится на шлюзе вместе с черновиком подключения.")+'</small>':'')+
    '<p role="status" id="progress" hidden>'+msg("Проверяем ответ сервера…")+'</p>',msg('Проверить'),async()=>{
      const operation=$('linkOperation').value,model=$('linkModel').value;
      const name=$('publicModel').value.trim();
      if(!valid(name))return feedback(format,$('publicModel'));
      if(owner(name))return feedback(taken+' '+occupied(owner(name)),$('publicModel'));
      const progress=$('progress');
      progress.hidden=false;
      try{
        const probe=await api(admin+'connect',{...card,operation,model,public:name,
          max_input_chars:operation==='audio.speak'&&$('probeChars').value?$('probeChars').valueAsNumber:undefined,
          voice:operation==='audio.speak'?$('probeVoice').value.trim():undefined,stream:operation==='llm.chat'&&$('linkStream').checked},revision);
        const next=await api(admin+'console/inspect',{digest:probe.digest});
        if(progress.isConnected)reviewPackage(revision,probe.digest,next,{...probe,card});
      }catch(e){
        if(e.message==='412'||e.message==='409')throw e;
        if(e.code==='model_name_taken')return feedback(taken,$('publicModel'));
        if(e.code==='invalid_model_name')return feedback(format,$('publicModel'));
        if(e.code==='provider_denied')return feedback(msg("Ключ видит модель, но сервер запретил эту операцию. Проверьте права ключа."));
        feedback(e.message==='503'?msg('Узел занят или отключён. Повторите позже.'):
          msg("Проверка не прошла. Проверьте операцию, права ключа и формат ответа. Конфигурация не изменилась."));
      }finally{progress.hidden=true}
    });
  $('cancel').textContent=msg('Назад');
  $('cancel').onclick=back;
  if($('audioBatch'))$('audioBatch').onclick=chooseAudio;
  const model=$('linkModel'),op=$('linkOperation');
  const occupied=m=>msg("Уже подключена на узле")+' '+[...new Set(m.offers.map(o=>o.node))].join(', ')+' · '+m.id;
  op.onchange=()=>{
    $('charsRow').hidden=$('probeChars').disabled=op.value!=='audio.speak';
    $('voiceRow').hidden=$('probeVoice').disabled=op.value!=='audio.speak';
    $('streamRow').hidden=op.value!=='llm.chat';
    const selected=list.find(r=>r.id===model.value);
    const hint=selected?.token_hints;
    $('linkHint').textContent=({'llm.chat':(hint?.context||hint?.output?tokenSummary(selected)+'. ':'')+
      msg("Тестовый запрос «Reply with pong.» с лимитом 512 токенов. Публикация на следующем шаге."),
      'text.embed':msg("Проверим размерность, одиночный текст и пакет. Для новой модели нужен отдельный индекс."),
      'audio.speak':msg("Укажите ID голоса на сервере. Проверим синтез слова Hello в WAV."),
      'audio.diarize':msg("Проверим разметку говорящих на двух секундах тишины."),
      'audio.vad':msg("Проверим поиск речи на двух секундах тишины."),
      'decision.evaluate':msg("Проверим выбор, ответ да/нет и шкалу на тестовом тексте.")})[op.value]||'';
  };
  model.onchange=()=>{
    const row=list.find(r=>r.id===model.value);
    op.innerHTML=options((row?.profiles||[]).map(id=>[id,names[id]||appTypes[id]?.label||id]));
    const original=row?.id.replace(/-sha256-[a-f0-9]{64}$/,'')||'';
    const existing=owner(original);
    const base=valid(original)?original:original.replace(/[^a-zA-Z0-9_./:@+-]+/g,'-').replace(/^[^a-zA-Z0-9]+/,'')||'model';
    let name=base.slice(0,256);
    if(existing)name=(card.node+'/'+base).slice(0,256);
    for(let i=2;owner(name);i++){
      const suffix='-'+i;
      name=base.slice(0,256-suffix.length)+suffix;
    }
    $('publicModel').value=row?name:'';
    $('nameHint').hidden=!row||!existing;
    $('nameHint').textContent=existing?occupied(existing):'';
    $('submit').disabled=!row;
    op.onchange();
  };
  if($('narrowModels'))$('narrowModels').oninput=e=>{
    model.innerHTML=options(list.filter(r=>r.id.toLowerCase().includes(e.target.value.trim().toLowerCase())).map(r=>[r.id,r.id]));
    model.onchange();
  };
  model.onchange();
}
function probeSummary({offer,offers,elapsed_ms,card}){
  if(offers)return '<div class="inset">'+state(msg("Проверка пройдена"),'ok')+code(card.node)+
    offers.map(o=>'<div>'+code(o.model)+' · '+esc(textOperations[o.operation]?.[0]||appTypes[o.operation]?.label||(o.operation==='audio.realtime'?'Realtime':o.operation))+(o.features.includes('sse')?' · SSE':'')+'</div>').join('')+
    '<small>'+msg("Время проверки")+' · '+ms(elapsed_ms)+'</small></div>';
  return '<div class="inset">'+state(msg("Проверка пройдена"),'ok')+
    '<h3>'+esc(offer.model)+'</h3>'+
    '<p>'+esc(card.node)+' · '+esc(textOperations[offer.operation]?.[0]||appTypes[offer.operation]?.label||offer.operation)+'</p>'+
    '<small>'+msg("Время проверки")+' · '+ms(elapsed_ms)+'</small>'+
    '<details><summary>'+msg("Параметры запроса")+'</summary>'+
    '<p>'+msg('Модель')+' · '+code(offer.upstream_model)+'</p>'+
    '<p>'+msg('Профиль')+' · '+code(offer.profile)+'</p>'+
    '<p>'+esc([...offer.parameters,...offer.features].join(', '))+'</p>'+
    (offer.limits?.max_input_chars?'<small>'+charsHint(offer.limits.max_input_chars)+'</small>':'')+
    (offer.domains?.voice?'<small>'+msg('Голос')+' · '+esc(offer.domains.voice.join(', '))+'</small>':'')+
    (offer.domains?.dimensions?'<small>'+msg('Размерность')+' · '+offer.domains.dimensions.min+'</small>':'')+'</details>'+
    (card.origin?code(card.origin)+'<small>'+esc(card.provider||card.owner||card.node)+' · '+msg('Параллельность')+' '+card.slots+'</small>':'')+
    (card.window?'<small>'+esc(scheduleLabel(card.window))+'</small>':'')+'</div>';
}

function validNodeKey(kind,key,required){
  if(kind==='zato')return /^zk_[a-f0-9]{32}\.[a-f0-9]{64}$/.test(key);
  return (!required||key)&&!/^(op|zk|zs)_|[^!-~]/.test(key);
}
function keyHint(kind){
  return kind==='zato'?msg('На удалённом шлюзе создайте ключ с опцией «Для другого ZATO».'):msg("Нужен ключ провайдера.");
}
function nodeError(error){
  return ({
    gateway_key_required:msg('Обычный клиентский ключ не подходит для подключения шлюза.'),
    local_key:msg('Этот ключ выдан здесь. Нужен ключ удалённого ZATO.'),
    routing_loop:msg('Обнаружен цикл или превышен лимит в четыре шлюза.'),
    peer_changed:msg('Удалённый шлюз изменился. Получите каталог заново.'),
    missing_models:msg('Новый ключ не даёт доступа ко всем подключённым моделям.'),
    provider_denied:msg('Сервер отклонил ключ. Проверьте право читать каталог.')
  })[error.code];
}
function nodeKey(item,info){
  const peer=item.kind==='zato';
  form(info.auth_mode==='file'?msg('Заменить ключ'):msg('Добавить ключ'),'key',
    '<div class="inset"><strong>'+esc(item.id)+'</strong>'+code(info.base_url)+'</div>'+
    '<label>'+(peer?msg('Ключ другого ZATO'):msg('Ключ провайдера'))+
    '<input type="password" id="replacement" required autofocus maxlength="4096" autocomplete="new-password" spellcheck="false">'+
    (peer?'<small>'+keyHint('zato')+'</small>':'')+'</label>'+
    '<p class="help">'+msg('Сначала проверим каталог с новым ключом. При ошибке настройки сохранятся без изменений.')+'</p>',
    msg('Проверить и сохранить'),async()=>{
      const input=$('replacement'),key=input.value.trim();
      if(!validNodeKey(item.kind,key,true))return feedback(keyHint(item.kind),input);
      try{
        await api(admin+'deployments/'+encodeURIComponent(item.id)+'/key',{key},info.revision);
        input.value='';
        await complete(msg("Ключ узла сохранён"));
      }catch(e){
        if(e.message==='412')throw e;
        feedback(nodeError(e)||msg('Не удалось подтвердить замену ключа. Проверьте доступ к каталогу.'),input);
      }
    });
  $('cancel').textContent=msg('Назад');
  $('cancel').onclick=()=>editNode(item);
}
function peerDetails(row){
  const aliases=(row.aliases||[]).map(esc).join(', ');
  return (aliases?'<small>'+aliases+'</small>':'')+
    (row.capabilities||[]).map(o=>{
      const title=textOperations[o.operation]?.[0]||appTypes[o.operation]?.label||o.operation;
      const lines=[title,...(o.features||[]).map(f=>f==='sse'?'SSE':f),
        generatesText(o)?tokenSummary(o):'',
        o.domains?.dimensions?msg('Размерность')+' '+o.domains.dimensions.min:'',
        !o.private?msg('Внешняя обработка'):'',
        !o.supported?msg('Только в каталоге'):!o.ready?msg('Сейчас недоступна'):'',
        !o.supported&&!o.private?msg('Требуется внешняя обработка'):'',
        !o.ready&&o.next_open?new Date(o.next_open*1000).toLocaleString(uiLocale):''];
      return '<small>'+esc(lines.filter(Boolean).join(' · '))+'</small>';
    }).join('');
}
function peerModels(card,catalog,revision,back,focus){
  const models=focus?catalog.models.filter(m=>m.id===focus):catalog.models;
  if(!models.length)return feedback(msg('По этому ключу нет доступных моделей.'));
  const used=new Set(snapshot.models.flatMap(m=>[m.id,...m.aliases]));
  const prefix=snapshot.nodes.map(n=>n.provider);
  const taken=name=>used.has(name)||prefix.some(p=>name.startsWith(p+'/')&&used.has(name.slice(p.length+1)));
  function suggested(id){
    const base=(taken(id)?card.node+'/':'')+id;
    let name=base.slice(0,256);
    for(let i=2;taken(name);i++)name=base.slice(0,255-String(i).length)+'-'+i;
    used.add(name);
    return name;
  }
  const eligible=m=>m.capabilities.some(c=>c.available);
  const ready=m=>m.capabilities.filter(c=>c.available).every(c=>c.ready);
  const selected=focus||models.find(m=>eligible(m)&&ready(m))?.id;
  const rows=models.map((m,i)=>{
    const checked=m.id===selected;
    const label=eligible(m)?'<label class="switchRow"><input name="import" type="checkbox" value="'+i+'"'+
      (checked?' checked':'')+'><span>'+esc(m.id)+'</span></label>':code(m.id);
    return '<div class="inset">'+label+peerDetails(m)+
      (eligible(m)?'<label class="importName"'+(checked?'':' hidden')+'>'+msg('Имя в ZATO')+
        '<input maxlength="256" id="peerName'+i+'" value="'+esc(suggested(m.id))+'"></label>':'')+'</div>';
  });
  form(msg('Импорт из ZATO'),'box',
    '<div class="detailAction">'+code(card.node)+state(card.external?msg('Внешний'):msg('Частный'),card.external?'warn':'ok')+'</div>'+
    (models.length>8?'<input id="peerSearch" type="search" aria-label="'+msg('Найти модель')+'" placeholder="'+msg('Найти модель')+'">':'')+
    '<fieldset id="peerModels"><legend>'+msg('Модели')+'</legend>'+modelTools()+
    '<div class="formGroup">'+rows.join('')+'</div></fieldset>'+
    '<p class="help">'+msg('Проверим Chat, Responses и векторы тестовыми запросами. Остальные операции сверим с каталогом.')+'</p>'+
    (card.external?'<label class="switchRow"><input type="checkbox" required><span>'+msg('Разрешаю запросы внешнему провайдеру. Возможна оплата.')+'</span></label>':'')+
    '<p id="progress" role="status" hidden>'+msg("Проверяем ответ сервера…")+'</p>',msg("Проверить"),async()=>{
      const imports=[],names=new Set();
      for(const field of $('peerModels').querySelectorAll('input:checked')){
        const input=$('peerName'+field.value),name=input.value.trim();
        if(!/^[a-zA-Z0-9][a-zA-Z0-9_./:@+-]{0,255}$/.test(name))
          return feedback(msg("Начните с латинской буквы или цифры. Допустимы также _ . / : @ + -"),input);
        if(names.has(name))return feedback(msg("Имя уже занято. Выберите другое."),input);
        names.add(name);
        imports.push({model:models[Number(field.value)].id,public:name});
      }
      if(!imports.length)return feedback(msg('Выберите модель.'));
      const progress=$('progress');
      progress.hidden=false;
      try{
        const probe=await api(admin+'connect',{...card,imports,gateway:catalog.gateway,remote_revision:catalog.remote_revision},revision);
        const next=await api(admin+'console/inspect',{digest:probe.digest});
        if(progress.isConnected)reviewPackage(revision,probe.digest,next,{...probe,card});
      }catch(e){
        if(e.message==='412')throw e;
        if(e.code==='model_name_taken')return feedback(msg("Имя уже занято. Выберите другое."));
        feedback(nodeError(e)||msg('Проверка не прошла. Проверьте доступность выбранных моделей и права ключа.'));
      }finally{progress.hidden=true}
    });
  const group=$('peerModels');
  modelSelection(group);
  if($('peerSearch'))$('peerSearch').oninput=e=>{
    const term=e.target.value.toLowerCase().trim();
    group.querySelectorAll('.inset').forEach((el,i)=>{
      const m=models[i];
      el.hidden=![m.id,...(m.aliases||[])].join(' ').toLowerCase().includes(term);
    });
    $('selectAllModels').disabled=!!term||!group.querySelector('[name=import]');
  };
  group.onchange=()=>{
    for(const field of group.querySelectorAll('[name=import]'))
      $('peerName'+field.value).closest('label').hidden=!field.checked;
    if($('peerSearch'))$('peerSearch').oninput({target:$('peerSearch')});
    $('submit').disabled=!group.querySelector('input:checked');
  };
  group.onchange();
  $('cancel').textContent=msg('Назад');
  $('cancel').onclick=back;
}
