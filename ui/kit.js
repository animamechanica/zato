'use strict';
const $=id=>document.getElementById(id);
function active() {
  const section=location.hash||'#kit';
  document.querySelectorAll('nav a').forEach(a=>{
    a.classList.toggle('nav-active',a.hash===section);
    if(a.hash===section)a.setAttribute('aria-current','page');
    else a.removeAttribute('aria-current');
  });
}
window.addEventListener('hashchange',active);
active();
$('theme').onclick=()=>{
  const root=document.documentElement;
  if(root.dataset.tone)delete root.dataset.tone;
  else root.dataset.tone='ink';
  $('theme').querySelector('span').textContent=root.dataset.tone?msg("Светлая тема"):msg("Тёмная тема");
  $('theme').querySelector('use').setAttribute('href',root.dataset.tone?'#sun':'#moon');
};
document.querySelectorAll('[data-step]').forEach(button=>{
  button.onclick=()=>$('count').stepUp(Number(button.dataset.step));
});
const hint=$('hint').textContent;
$('client').oninput=()=>{
  const valid=/^[a-zA-Z0-9._-]{0,128}$/.test($('client').value);
  $('client').setAttribute('aria-invalid',String(!valid));
  $('hint').classList.toggle('bad',!valid);
  $('hint').textContent=valid?hint:msg("Проверьте символы в названии клиента.");
};
const weekdays=$('sampleDays');
weekdays.innerHTML=dayInputs([0,1,2,3,4]);
weekdays.onchange=()=>{
  const selected=weekdays.querySelectorAll('input:checked').length;
  $('daysResult').textContent=selected+' / 7';
};
weekdays.onchange();
const reason=document.querySelector('textarea');
reason.oninput=()=>{
  const valid=!!reason.value.trim();
  reason.setAttribute('aria-invalid',String(!valid));
  $('required').hidden=valid;
};
const updateModels=modelSelection($('sampleModels'));
function showFilters(){
  $('sampleFilters').innerHTML=filterChip('app',msg("Приложение"),'demo-agent')+filterChip('node',msg("Узел"),'alpha');
}
showFilters();
const sampleMetrics=[[msg("До первого байта"),'p50','firstByte'],[msg("Ответ"),'p95'],
  [msg("ZATO за запрос"),'p95','gatewayTime'],[msg("ZATO до первого токена"),'p95','gatewayFirst']];
sampleMetrics.forEach((args,i)=>$('sampleMetrics').children[i].insertAdjacentHTML('afterbegin',metricLabel(...args)));
$('sampleFilters').onclick=e=>e.target.closest('[data-remove-filter]')?.remove();
$('resetKit').onclick=()=>{
  document.querySelectorAll('input,textarea,select:not(#language)').forEach(field=>{
    if(field.type==='checkbox')field.checked=field.defaultChecked;
    else if(field.tagName==='SELECT')field.selectedIndex=0;
    else field.value=field.defaultValue;
  });
  for(const group of document.querySelectorAll('vetka-segments'))group.querySelector('button').click();
  weekdays.onchange();
  updateModels();
  showFilters();
  filterSamples();
  reason.oninput();
  $('client').oninput();
};
function openDialog(danger){
  $('modalTitle').textContent=danger?msg("Вывести узел"):msg("Проверка маршрута");
  $('accept').className='ui-button '+(danger?'danger':'primary');
  $('accept').textContent=danger?msg("Вывести"):msg("Готово");
  $('modal').showModal();
}
$('preview').onclick=()=>openDialog(false);
$('confirm').onclick=()=>openDialog(true);
$('closeDialog').onclick=$('cancel').onclick=()=>$('modal').close();
let timer;
$('accept').onclick=()=>{
  $('modal').close();
  $('toast').hidden=false;
  $('toast').textContent=msg("Пример выполнен. Данные не изменились.");
  clearTimeout(timer);
  timer=setTimeout(()=>{$('toast').hidden=true},2500);
};

$('kitGroup').addEventListener('select-option',e=>{
  $('kitGroupValue').textContent={tenant:msg("Клиент · demo-agent"),key_id:msg("Ключ · образец"),
    node:msg("Узел · alpha"),model:msg("Модель · chat/default")}[e.detail];
});
for(const id of ['sampleActions','sampleSizes'])$(id).onclick=e=>{
  const button=e.target.closest('button');
  if(!button)return;
  if(button.classList.contains('danger'))return openDialog(true);
  $('sampleResult').textContent=msg("Выбрано —")+" "+(button.textContent||button.getAttribute('aria-label'));
};
$('sampleToasts').onclick=e=>{
  const button=e.target.closest('button');
  if(!button)return;
  $('toast').textContent=button.textContent;
  $('toast').hidden=false;
  clearTimeout(timer);
  timer=setTimeout(()=>{$('toast').hidden=true},3000);
};
function filterSamples(){
  const status=$('sampleFilter').querySelector('[aria-pressed=true]').value;
  const needle=$('sampleSearch').value.toLowerCase().trim();
  const rows=[...$('sampleTable').tBodies[0].rows];
  for(const row of rows)row.hidden=!row.cells[0].textContent.includes(needle)||
    !!status&&status!==row.cells[2].textContent.trim();
  $('sampleEmpty').hidden=rows.some(row=>!row.hidden);
}
$('sampleFilter').addEventListener('select-option',filterSamples);
$('sampleSearch').oninput=filterSamples;
function plotHours(count){
  const values=[14,28,22,58,45,19,32,55,47,38,61,24];
  $('sampleChart').replaceChildren();
  $('samplePoint').textContent='';
  values.forEach((value,i)=>{
    if(i<values.length-count)return;
    const label=(8+i)+msg(":00 · запросов")+" "+value;
    const button=document.createElement('button');
    button.setAttribute('aria-label',label);
    button.style.setProperty('--height',value/64*100+'%');
    button.dataset.info=label;
    $('sampleChart').append(button);
  });
}
bindChartHints($('sampleChart').closest('.ui-chart'));
plotHours(12);
function renderSeriesExample(kind){
  const [label,values,format]={
    line:[msg("Время ответа · p95"),[140,280,220,580,450,800,650,900,620,710,370,520],n=>n+' '+msg("мс")],
    area:[msg("Попадания в кеш"),[.34,.4,.55,.42,.67,.91,.72,.56,null,.66,.85,.82],n=>Math.round(n*100)+'%'],
    bars:[msg("Запросы"),[14,28,22,58,45,19,32,55,47,38,61,24],String]
  }[kind];
  const date=i=>String(8+i).padStart(2,'0')+':00';
  const markers=values.map((_,i)=>i===3?'#18':i===7?'#19':'');
  const info=i=>[date(i)+' – '+date(i+1),values[i]===null?msg("Нет замеров"):format(values[i]),markers[i]].filter(Boolean).join(' · ');
  document.getElementById('seriesTitle').textContent=label;
  document.getElementById('seriesPeak').textContent=msg("Пик")+' '+format(Math.max(...values));
  document.getElementById('sampleSeries').innerHTML=seriesChart({label,kind,values,date,info,markers});
}
function initSeriesExample(){
  bindChartHints(document.getElementById('charts'));
  document.getElementById('seriesMetric').addEventListener('select-option',e=>renderSeriesExample(e.detail));
  renderSeriesExample('line');
}
initSeriesExample();
$('sampleHistory').innerHTML=historyChart([[.1,.28,10],[.45,.76,12],null,[0,0,9],[.7,1,6],[.26,.34,12]],
  msg("Загрузка лейнов"),n=>Math.round(n*100)+'%',i=>Math.floor(9+i)+(i%1?':30':':00'),true);
$('sampleHours').innerHTML=hourGrid(Array.from({length:168},(_,i)=>
  i%24<7||i%24>20?0:Math.floor((i%24-6)*(7-Math.floor(i/24))/3)));
$('sampleRank').innerHTML=metricBars([{title:'Chat A',value:174,note:msg("Замеры")+' · 20'},
  {title:'Chat B',value:322,note:msg("Замеры")+' · 15'}],n=>n+' '+msg("мс"));
bindChartHints($('sampleHistory'));
bindChartHints($('sampleHours'));
const sampleIds=['chat/default','asr/local','embed/local','speaker/wespeaker'];
$('sampleAliases').innerHTML=aliasChanges([
  {alias:'chat/default',previous:'local-chat-v1',model:'local-chat-v2'},
  {alias:'speaker/wespeaker',model:'pyannote/wespeaker-voxceleb-resnet34-LM'},
  {alias:'asr/old',previous:'speech-v1'}
]);
$('samplePreview').innerHTML=listPreview(sampleIds);
$('sampleList').innerHTML=sampleIds.map(code).join('<br>');
$('sampleRange').addEventListener('select-option',e=>plotHours(Number(e.detail)));
for(const card of document.querySelectorAll('.kit-fields')){
  const details=document.createElement('details');
  details.className='source';
  details.innerHTML="<summary>"+msg("Пример разметки")+"</summary><pre></pre>";
  const copy=card.cloneNode(true);
  copy.querySelectorAll('.indicator').forEach(el=>el.remove());
  if(card.id==='charts')copy.querySelector('#sampleSeries').replaceChildren();
  const source=details.querySelector('pre');
  source.textContent=copy.innerHTML.trim().replace(/\n    /g,'\n');
  if(card.id==='charts'){
    source.textContent=copy.outerHTML+'\n\n'+renderSeriesExample.toString()+
      '\n'+initSeriesExample.toString()+'\ninitSeriesExample();';
  }
  card.append(details);
}
// A translated page can still be hidden when the browser resolves its fragment.
const initialSection=location.hash;
if(initialSection)document.fonts.ready.then(()=>{
  if(!scrollY&&location.hash===initialSection)$(initialSection.slice(1))?.scrollIntoView();
});
{
  const graph=$('graphSample');
  const key={kind:'keys',id:'notebook',title:'notebook',note:'demo',connect:msg("Изменить доступ")};
  const chat={kind:'models',id:'chat',title:'chat/default',note:'Chat'};
  const speech={kind:'models',id:'speech',title:'voice/local',note:'audio.transcribe'};
  const node={kind:'nodes',title:'studio',note:'local',status:'ready',extra:msg("Готов")};
  const provider={kind:'providers',title:'home',note:msg("Частный")};
  const pool={kind:'groups',title:'gpu',note:msg("Общий лимит")+' · 4'};
  let linked=chat;
  const paint=()=>graph.classList.contains('infrastructure')?graph.update([
    {title:msg("Провайдеры"),items:[provider]},
    {title:msg("Пулы ресурсов"),items:[pool]},
    {title:msg("Узлы"),items:[node]},
    {title:msg("Модели"),items:[chat,speech]}
  ],[provider,pool].flatMap(input=>[chat,speech].map(model=>[input,node,model]))):graph.update([
    {title:msg("Ключи"),items:[key]},
    {title:msg("Модели"),items:[chat,speech]},
    {title:msg("Узлы"),items:[node]}
  ],[[key,linked,node],[null,linked===chat?speech:chat,node]]);
  graph.onconnect=(_,target)=>{
    if(target)linked=target;
    $('graphMessage').textContent=target?key.title+' → '+target.title:msg("Выберите модель, чтобы изменить доступ.");
    key.selected=!target;
    paint();
  };
  graph.onpick=item=>{
    if(graph.classList.contains('infrastructure'))return graph.highlight(item);
    if(item.kind==='models')graph.onconnect(key,item);
    else graph.onconnect(key);
  };
  $('mapMode').addEventListener('select-option',e=>{
    const infra=e.detail==='infrastructure';
    graph.classList.toggle('infrastructure',infra);
    $('graphMessage').textContent=infra?msg("Провайдер определяет доступ по ключу. Пул ограничивает нагрузку на общее оборудование."):
      msg("Перетащите плюс от ключа к модели или нажмите его и выберите модель.");
    paint();
  });
  paint();
}
