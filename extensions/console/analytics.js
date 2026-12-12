'use strict';

const dimensions={tenant:'Клиент',key_id:'Ключ',node:'Узел',model:'Модель'};
const periods=[['1','За час'],['6','За 6 часов'],['24','За сутки'],['168','За 7 дней'],['720','За 30 дней'],
  ['2160','За 90 дней'],['8760','За год'],['17520','За 2 года']];
const fmt=new Intl.NumberFormat('ru-RU',{maximumFractionDigits:2});
const timeFmt=new Intl.NumberFormat('ru-RU',{maximumFractionDigits:3});
const number=n=>Number.isFinite(n)?fmt.format(n):'—';
const ms=n=>Number.isFinite(n)?timeFmt.format(n)+' мс':'—';
// End-to-end timings are truncated to whole milliseconds by the gateway.
const elapsed=n=>n===0?'<1 мс':ms(n);
const pct=n=>Number.isFinite(n)?number(n*100)+'%':'—';
const labelFor=(field,value)=>!value?'Без привязки':field==='key_id'?short(value):field==='node'?nodeLabel(value):value;
const serviceMetrics={
  questions:'Вопросы',options:'Варианты ответа',state_tokens:'Токены контекста',
  units_charged:'Единицы Decisions',state_truncated:'Контекст усечён',
  tts_characters:'Символы синтеза',audio_seconds:'Длительность записи, с',
  clean_duration_ms:'Чистая речь, мс',speech_ratio:'Доля речи в записи',
  overlap_ratio:'Доля речи с наложением голосов',noise_ratio:'Доля шума',
  single_speaker:'Один говорящий (0 или 1)',diarized_segments:'Размеченные реплики',
  diarized_speakers:'Говорящих в записи',
  api_queue_ms:'Ожидание в очереди API, мс',upstream_ms:'Внутренний HTTP-запрос сервиса, мс',
  normalize_ms:'Подготовка аудио, мс',vad_ms:'Поиск участков речи, мс',
  decode_ms:'Распознавание, мс',diarization_ms:'Разделение по голосам, мс',
  embedding_ms:'Вычисление вектора голоса, мс',
  tts_qwen:'Синтез Qwen',tts_espeech:'Синтез ESpeech'
};
const metricNames={
  ...Object.fromEntries(Object.entries(serviceMetrics).map(([k,v])=>['service.'+k,v])),
  ms:'Общее время, мс',gateway_ms:'Обработка в ZATO, мс',upstream_ms:'Ожидание узла с сетью, мс',
  headers_ms:'До заголовков, мс',ttfb_ms:'До первого байта, мс',
  ttft_ms:'До первого токена SSE, мс',input_bytes:'Вход, байт',output_bytes:'Выход, байт',
  attempts:'Попытки',prompt_tokens:'Токены на входе',completion_tokens:'Токены на выходе',
  input_cache_read:'Токены из кеша',input_cache_write:'Записано в кеш',input_uncached:'Вне кеша',
  output_text:'Токены текста',output_reasoning:'Токены рассуждения'
};
const nodeMetrics={
  lanes:'Лейны',busy:'Занятые лейны',queued:'В очереди',context_tokens:'Контекст на лейн',
  kv_ratio:'Активный KV, доля',cache_hits:'Токены из кеша',cache_queries:'Проверено токенов',
  prompt_tps:'Префилл, ток/с',decode_tps:'Генерация, ток/с',prompt_tokens:'Обработано вне кеша',
  generated_tokens:'Сгенерировано',draft_tokens:'Черновые токены',accepted_tokens:'Принято токенов',
  latency_ms:'Среднее время, мс',queue_ms:'Очередь, мс',prefill_ms:'Префилл, мс',decode_ms:'Генерация, мс',
  ttft_ms:'До первого токена, мс',inter_token_ms:'Между токенами, мс',requests:'Запросы',
  preemptions:'Вытеснения',device_lost:'Потери устройства',max_tokens_seen:'Макс. токенов',
  age_secs:'Возраст замера, с'
};
function metricDetails(title,values,labels={}) {
  const fields=Object.entries(values).map(([k,v])=>'<div><dt>'+esc(labels[k]||k)+'</dt><dd>'+
    (typeof v==='boolean'?(v?'Да':'Нет'):number(v))+'</dd></div>');
  return '<details class="metricDetails"><summary>'+esc(title)+'</summary><dl>'+fields.join('')+'</dl></details>';
}

let reportId=0, statsQuery;
function resetAnalytics() {
  reportId++;
  statsQuery={hours:24,group:'tenant',filters:{}};
}
resetAnalytics();
function analyticsAction(section,item) {
  const field=section==='nodes'?'node':'key_id';
  if(item.gufo)$('detail').insertAdjacentHTML('beforeend',metricDetails('Весь узел Gufo',item.gufo,nodeMetrics));
  const link=document.createElement('a');
  link.href='#analytics';
  link.className='secondary';
  link.innerHTML=icon('chart')+'Статистика '+(field==='node'?'узла':'ключа');
  link.onclick=()=>{resetAnalytics();statsQuery.filters[field]=item.id};
  $('detail').append(link);
}
function stat(label,value,note,id='') {
  return '<div class="stat"><span class="metric-label">'+esc(label)+'</span><strong'+(id?' id="'+id+'"':'')+'>'+
    esc(value)+'</strong><p>'+esc(note)+'</p></div>';
}
function nodeSummary(node) {
  const g=node.gufo;
  if(!g)return '';
  const ratio=g.cache_queries&&g.cache_hits<=g.cache_queries?g.cache_hits/g.cache_queries:null;
  return '<section class="sheet gufo"><div class="detailAction"><h2>Gufo · '+esc(nodeLabel(node.id))+'</h2>'+
    code(number(g.age_secs)+' с назад')+'</div><p>Весь узел, включая трафик вне ZATO. Кеш и средние значения — с запуска Gufo.</p>'+
    '<div class="stats">'+stat('Лейны',number(g.busy)+' / '+number(g.lanes),'Занято · в очереди '+number(g.queued))+
    stat('Кеш префикса',pct(ratio),'Активный KV · '+pct(g.kv_ratio))+
    stat('Скорость',number(g.decode_tps)+' ток/с','Префилл · '+number(g.prompt_tps)+' ток/с')+
    stat('Первый токен',ms(g.ttft_ms),'Очередь · '+ms(g.queue_ms))+'</div>'+
    metricDetails('Все показатели Gufo',g,nodeMetrics)+'</section>';
}
const charts={
  requests:['Запросы',number],errors:['Ошибки и обрывы',number],
  hit_rate:['Попадания в кеш',pct],p95_ms:['Время ответа · p95',elapsed],
  p50_ms:['Время ответа · p50',elapsed],
  gateway_p95_ms:['ZATO · p95',ms],gateway_p50_ms:['ZATO · p50',ms],
  upstream_p95_ms:['Ожидание узла · p95',ms],upstream_p50_ms:['Ожидание узла · p50',ms],
  ttfb_ms:['Первый байт · p50',ms],
  ttft_ms:['Первый токен SSE · p50',ms],input:['Входные токены',number],
  output:['Выходные токены',number],cached:['Токены из кеша',number]
};
const stamp=(at,step)=>new Date(at).toLocaleString('ru-RU',step>=86400000?
  {day:'2-digit',month:'2-digit',year:'2-digit'}:step<24*3600000/30?
  {hour:'2-digit',minute:'2-digit'}:{day:'2-digit',month:'2-digit',hour:'2-digit',minute:'2-digit'});
const interval=step=>step>=86400000?number(step/86400000)+' дн.':
  step>=3600000?number(step/3600000)+' ч':number(step/60000)+' мин';
function chart(report,field) {
  const [title,format]=charts[field];
  const values=report.series.map(row=>field==='cached'&&!row.cache_samples?null:row[field]);
  const max=field==='hit_rate'?1:Math.max(...values.filter(Number.isFinite),0)||1;
  const x=i=>stamp(report.start+i*report.step,report.step);
  const width=300/values.length;
  const bars=values.map((n,i)=>{
    const y=n==null?0:Math.min(96,Math.max(2,96*n/max));
    const text=x(i)+' – '+x(i+1)+' · '+format(n);
    return '<g data-info="'+esc(text)+'"><title>'+esc(text)+'</title>'+
      '<rect class="zone" x="'+i*width+'" width="'+width+'" height="100"/>'+
      (y?'<rect x="'+(i*width+width*.1)+'" y="'+(98-y)+'" width="'+(width*.8)+'" height="'+y+'" rx="1" class="'+(n?'bar':'zero')+'"/>':'')+'</g>';
  }).join('');
  return '<div class="sheet plot"><div class="detailAction"><h3>'+title+'</h3><span>'+format(max)+'</span></div>'+
    '<svg role="img" aria-label="'+title+'" viewBox="0 0 300 100" preserveAspectRatio="none">'+
    '<path d="M0 2H300 M0 50H300 M0 98H300"/>'+bars+'</svg>'+
    '<div class="detailAction tick"><span>'+x(0)+'</span><span>'+x(values.length)+'</span></div>'+
    '<p role="status">'+(values.some(Number.isFinite)?'Интервал · '+interval(report.step):'Нет замеров за период')+'</p></div>';
}
function breakdown(data) {
  const field=statsQuery.group;
  const tabs=Object.entries(dimensions).map(([id,title])=>'<button data-group="'+id+'" aria-pressed="'+(field===id)+'">'+title+'</button>').join('');
  const rows=data.groups.map(({label,stats:s})=>
    '<tr><td>'+(label?'<button class="drill" data-label="'+esc(label)+'" title="'+esc(label)+'">'+esc(labelFor(field,label))+icon('next')+'</button>':'Без привязки')+
    '</td><td>'+number(s.requests)+'</td><td class="wide">'+number(s.errors)+'</td><td class="wide">'+number(s.input)+'</td>'+
    '<td class="wide">'+number(s.output)+'</td><td>'+pct(s.hit_rate)+'</td><td>'+esc(elapsed(s.p95_ms))+
    '<small class="compactTime">ZATO · '+ms(s.gateway_p95_ms)+'</small></td><td class="wide">'+ms(s.gateway_p95_ms)+'</td></tr>').join('');
  return '<section class="sheet split"><div class="detailAction"><h2>Сравнение</h2><div class="tabs">'+tabs+'</div></div>'+
    (rows?'<table><thead><tr><th>'+dimensions[field]+'</th><th>Вызовы</th><th class="wide">Сбои</th>'+
    '<th class="wide">Вход</th><th class="wide">Выход</th><th>Кеш</th><th>Ответ p95</th><th class="wide">ZATO p95</th></tr></thead><tbody>'+rows+'</tbody></table>':
    '<p>По выбранным условиям запросов пока нет.</p>')+
    (data.group_count>data.groups.length?'<p>Первые 200 групп из '+number(data.group_count)+' по числу запросов.</p>':'')+'</section>';
}
function metricTable(metrics) {
  const rows=Object.entries(metrics).map(([k,[sum,count]])=>
    '<tr><td title="'+esc(k)+'">'+esc(metricNames[k]||k)+'</td><td>'+(k.endsWith('_ms')?timeFmt.format(sum/count):number(sum/count))+
    '</td><td>'+number(count)+'</td></tr>').join('');
  return rows?'<details class="sheet metricDetails" id="extra"><summary>Подробные метрики · '+Object.keys(metrics).length+'</summary>'+
    '<table><thead><tr><th>Показатель</th><th>Среднее</th><th>Замеры</th></tr></thead><tbody>'+rows+'</tbody></table></details>':'';
}

function filterBar(report) {
  const box=(label,id,items,selected)=>'<label>'+label+'<select id="'+id+'" class="ui-control">'+options(items,selected)+'</select></label>';
  return box('Период','period',periods,String(statsQuery.hours))+
    Object.entries(dimensions).map(([field,title])=>{
      const selected=statsQuery.filters[field]||'';
      const ids=new Set(report.filters[field]||[]);
      if(selected)ids.add(selected);
      const entries=Array.from(ids,id=>[id,labelFor(field,id)]);
      return box(title,'by-'+field,[['','Все'],...entries],selected);
    }).join('');
}
function drawReport(data) {
  const t=data.total;
  const cached=t.cache_samples?number(t.cached)+' / '+number(t.cache_input)+' токенов':'Нет замеров';
  const warning=(data.dropped?'<p class="warn">За время работы потеряно записей · '+number(data.dropped)+'</p>':'')+
    (data.filters_truncated?'<p class="warn">В списках доступно до 1 000 последних значений.</p>':'');
  const timing=(label,p95,p50,count,id)=>stat(label,ms(p95),count?
    'Медиана · '+ms(p50)+' · замеров '+number(count):'Нет замеров',id);
  const summary='<section class="stats">'+stat('Запросы',number(t.requests),'Сбои и обрывы · '+number(t.errors),'requestCount')+
    stat('Cache hit rate',pct(t.hit_rate),cached,'hitRate')+
    stat('Первый байт',ms(t.ttfb_ms),'Токен SSE · p50 · '+ms(t.ttft_ms))+
    stat('Ответ · p95',elapsed(t.p95_ms),'Медиана · '+elapsed(t.p50_ms))+
    timing('ZATO · p95',t.gateway_p95_ms,t.gateway_p50_ms,t.gateway_samples,'gatewayTime')+
    timing('Узел · p95',t.upstream_p95_ms,t.upstream_p50_ms,t.upstream_samples,'upstreamTime')+'</section>';
  const notes='<p class="help">ZATO учитывает обработку и проксирование без ожидания клиента и узла. '+
    'Ожидание узла включает сеть и все попытки. Для WebSocket измерено только подключение. '+
    'Процентили рассчитаны отдельно, складывать их нельзя.</p>'+
    '<p class="help">Кеш — доля входных токенов из кеша. Счётчик получен для '+t.cache_samples+
    ' из '+t.requests+' запросов. Полный учёт токенов · '+t.complete+' из '+t.requests+'.</p>';
  const select=Object.entries(charts).map(([field,[title]])=>[field,title]);
  const picked=$('chooseMetric')?.value||(t.gateway_samples?'gateway_p95_ms':'p95_ms');
  const plots='<section class="plots">'+chart(data,'requests')+chart(data,'hit_rate')+
    '<div class="selectPlot"><label><select class="ui-control" id="chooseMetric" aria-label="Метрика на графике">'+
    options(select,picked)+'</select></label><div id="thirdPlot">'+chart(data,picked)+'</div></div></section>';
  const root=$('report');
  const expanded=Array.from(root.querySelectorAll('details'),d=>d.open);
  const nodes=snapshot.nodes.filter(n=>!statsQuery.filters.node||statsQuery.filters.node===n.id);
  root.innerHTML=warning+summary+notes+plots+breakdown(data)+metricTable(data.metrics)+
    nodes.map(nodeSummary).join('')+'<p class="help">Статистика хранится 2 года независимо от журнала. Прочерк означает, что замеров нет.</p>';
  root.querySelectorAll('details').forEach((el,i)=>el.open=!!expanded[i]);
  $('chooseMetric').onchange=e=>$('thirdPlot').innerHTML=chart(data,e.target.value);
  root.onpointerover=e=>{
    const bar=e.target.closest('g[data-info]');
    if(bar)bar.closest('.plot').querySelector('p').textContent=bar.dataset.info;
  };
  root.onclick=e=>{
    const tab=e.target.closest('[data-group]'), drill=e.target.closest('[data-label]');
    if(tab)statsQuery.group=tab.dataset.group;
    else if(drill)statsQuery.filters[statsQuery.group]=drill.dataset.label;
    else return;
    renderAnalytics();
  };
}

async function renderAnalytics() {
  const id=++reportId;
  if(!$('report'))$('view').innerHTML='<div id="reportFilters"></div><div id="report"><p>Загружаем статистику…</p></div>';
  const root=$('report');
  root.setAttribute('aria-busy','true');
  try {
    const data=await api(admin+'analytics',statsQuery);
    if(id!==reportId||!root.isConnected)return;
    const bar=$('reportFilters');
    const next=filterBar(data);
    if(bar.dataset.options!==next){
      bar.innerHTML=next;
      bar.dataset.options=next;
      bar.onchange=e=>{
        if(e.target.id==='period')statsQuery.hours=Number(e.target.value);
        else {
          const field=e.target.id.slice(3);
          if(e.target.value)statsQuery.filters[field]=e.target.value;
          else delete statsQuery.filters[field];
        }
        renderAnalytics();
      };
    }
    drawReport(data);
  }catch{
    if(id===reportId&&root.isConnected)root.innerHTML='<p class="warn">Статистика недоступна. Обновите данные позже.</p>';
  }finally{
    if(id===reportId)root.removeAttribute('aria-busy');
  }
}
