'use strict';

const dimensions={tenant:msg("Клиент"),key_id:msg("Ключ"),app:msg("Приложение"),node:msg("Узел"),model:msg("Модель"),
  operation:msg("Операция"),resolved:msg("Назначение"),model_revision:msg("Версия"),outcome:msg("Итог"),provider:msg("Провайдер")};
const periods=[['1',msg("За час")],['6',msg("За 6 часов")],['24',msg("За сутки")],['168',msg("За 7 дней")],['720',msg("За 30 дней")],
  ['2160',msg("За 90 дней")],['8760',msg("За год")],['17520',msg("За 2 года")]];
const fmt=new Intl.NumberFormat(uiLocale,{maximumFractionDigits:2});
const timeFmt=new Intl.NumberFormat(uiLocale,{maximumFractionDigits:3});
const number=n=>Number.isFinite(n)?fmt.format(n):'—';
const currency=digits=>new Intl.NumberFormat(uiLocale,{style:'currency',currency:'USD',maximumFractionDigits:digits});
const dollars=currency(4),fractions=currency(12);
function usd(value){
  if(!Number.isFinite(value))return '—';
  return (Math.abs(value)<0.01?fractions:dollars).format(value);
}
const priceMetrics={
  estimated_usd:[msg("Расходы"),'priced_calls'],
  cloud_usd:[msg("В облаке"),'cloud_calls'],
  savings_usd:[msg("Экономия"),'savings_calls']
};
const ms=n=>Number.isFinite(n)?timeFmt.format(n)+" "+msg("мс"):'—';
// End-to-end timings are truncated to whole milliseconds by the gateway.
const elapsed=n=>n===0?"<"+msg("1 мс"):ms(n);
const pct=n=>Number.isFinite(n)?number(n*100)+'%':'—';
function labelFor(report,field,value){
  if(field==='app')return appLabel(value);
  if(!value)return msg("Без привязки");
  if(field==='key_id')return report.key_names?.[value]||snapshot.keys.find(k=>k.id===value)?.tenant||msg("Без привязки");
  return field==='node'?nodeLabel(value):value;
}
const serviceMetrics={
  processing_ms:msg("Обработка аудио, мс"),rtf:'RTF',separate_ms:msg("Разделение по голосам, мс"),
  first_partial_ms:msg("До первого черновика, мс"),first_final_ms:msg("До первого результата, мс"),
  commit_to_final_ms:msg("От конца речи до результата, мс"),realtime_sessions:msg("Сессии Realtime"),
  realtime_errors:msg("Ошибки Realtime"),realtime_disconnects:msg("Разрывы Realtime"),preemptions:msg("Фоновые задания вытеснены"),
  questions:msg("Вопросы"),options:msg("Варианты ответа"),state_tokens:msg("Токены контекста"),
  units_charged:msg("Единицы Decisions"),state_truncated:msg("Контекст усечён"),
  tts_characters:msg("Символы синтеза"),audio_seconds:msg("Длительность записи, с"),
  clean_duration_ms:msg("Чистая речь, мс"),speech_ratio:msg("Доля речи в записи"),
  overlap_ratio:msg("Доля речи с наложением голосов"),noise_ratio:msg("Доля шума"),
  single_speaker:msg("Один говорящий (0 или 1)"),diarized_segments:msg("Размеченные реплики"),
  diarized_speakers:msg("Говорящих в записи"),
  api_queue_ms:msg("Ожидание в очереди API, мс"),upstream_ms:msg("Внутренний HTTP-запрос сервиса, мс"),
  normalize_ms:msg("Подготовка аудио, мс"),vad_ms:msg("Поиск участков речи, мс"),
  decode_ms:msg("Распознавание, мс"),diarization_ms:msg("Разделение по голосам, мс"),
  embedding_ms:msg("Вычисление вектора голоса, мс"),
  tts_qwen:msg("Синтез Qwen"),tts_espeech:msg("Синтез ESpeech")
};
const metricNames={
  ...Object.fromEntries(Object.entries(serviceMetrics).map(([k,v])=>['service.'+k,v])),
  ms:msg("Общее время, мс"),gateway_ms:msg("Обработка в ZATO, мс"),upstream_ms:msg("Ожидание узла с сетью, мс"),
  gateway_ttft_ms:msg("ZATO до первого токена")+', '+msg("мс"),
  gateway_stream_ms:msg("ZATO при передаче SSE")+', '+msg("мс"),sse_events:msg("События SSE"),
  wire_bytes:msg("Сжатый запрос, байт"),wire_output_bytes:msg("Сжатый ответ, байт"),sse_full_parse:msg("Полный разбор SSE"),
  headers_ms:msg("До заголовков, мс"),ttfb_ms:msg("До первого байта, мс"),
  ttft_ms:msg("До первого токена SSE, мс"),input_bytes:msg("Вход, байт"),output_bytes:msg("Выход, байт"),
  attempts:msg("Попытки"),prompt_tokens:msg("Токены на входе"),completion_tokens:msg("Токены на выходе"),
  input_cache_read:msg("Токены из кеша"),input_cache_write:msg("Записано в кеш"),input_uncached:msg("Вне кеша"),
  output_text:msg("Токены текста"),output_reasoning:msg("Токены рассуждения")
};
const nodeMetrics={
  lanes:msg("Лейны"),busy:msg("Занятые лейны"),queued:msg("В очереди"),context_tokens:msg("Контекст на лейн"),
  kv_ratio:msg("Активный KV, доля"),cache_hits:msg("Токены из кеша"),cache_queries:msg("Проверено токенов"),
  prompt_tps:msg("Префилл, ток/с"),decode_tps:msg("Генерация, ток/с"),prompt_tokens:msg("Обработано вне кеша"),
  generated_tokens:msg("Сгенерировано"),draft_tokens:msg("Черновые токены"),accepted_tokens:msg("Принято токенов"),
  latency_ms:msg("Среднее время, мс"),queue_ms:msg("Очередь, мс"),prefill_ms:msg("Префилл, мс"),decode_ms:msg("Генерация, мс"),
  ttft_ms:msg("До первого токена, мс"),inter_token_ms:msg("Между токенами, мс"),requests:msg("Запросы"),
  preemptions:msg("Вытеснения"),device_lost:msg("Потери устройства"),max_tokens_seen:msg("Макс. токенов"),
  age_secs:msg("Возраст замера, с"),active:msg("В работе"),records:msg("Записей в выборке"),
  completed:msg("Завершено"),errors:msg("Ошибки HTTP"),timed:msg("Замеры"),
  p50_ms:msg("Медиана, мс"),p95_ms:msg("Время ответа · p95")+' ('+msg('мс')+')'
};
function metricDetails(title,values,labels={}) {
  const fields=Object.entries(values).map(([k,v])=>'<div><dt>'+esc(Object.hasOwn(labels,k)?labels[k]:k)+'</dt><dd>'+
    (typeof v==='boolean'?(v?msg("Да"):msg("Нет")):number(v))+'</dd></div>');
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
  if(item.telemetry)$('detail').insertAdjacentHTML('beforeend',telemetryDetails(item.telemetry));
  const link=document.createElement('a');
  link.href='#analytics';
  link.className='secondary';
  link.innerHTML=icon('chart')+msg("Статистика")+" "+(field==='node'?msg("узла"):msg("ключа"));
  link.onclick=()=>{resetAnalytics();statsQuery.filters[field]=item.id};
  $('detail').append(link);
}
function stat(label,value,note,id='',percentile='') {
  const details=[].concat(note).filter(Boolean).map(part=>'<span>'+esc(part)+'</span>').join('');
  const empty=value==='—'&&!details;
  return '<div class="stat">'+metricLabel(label,percentile,id)+
    '<strong'+(id?' id="'+id+'"':'')+(empty?' class="metric-empty"':'')+'>'+
    esc(empty?msg("Нет замеров"):value)+'</strong>'+(details?'<p>'+details+'</p>':'')+'</div>';
}
function telemetryDetails(sample){
  if(sample.format==='prometheus')return metricDetails(msg("Показатели сервиса")+' · '+sample.source,sample.series);
  const values={...sample.values,age_secs:sample.age_secs};
  return metricDetails(msg("Показатели сервиса")+' · '+sample.source,values,nodeMetrics)+
    (Object.keys(sample.series).length?metricDetails(msg("Счётчики и датчики"),sample.series):'');
}
function nodeSummary(node,history) {
  const sample=node.telemetry||{values:{},format:history.format},g=sample.values;
  const title=({gufo:'Gufo',llama:'llama.cpp',prometheus:'Prometheus'})[sample.format];
  const name=(title?title+' · ':'')+nodeLabel(node.id);
  const ratio=g.cache_queries&&g.cache_hits<=g.cache_queries?g.cache_hits/g.cache_queries:null;
  let note=msg("Показатели всего узла, включая запросы вне ZATO.");
  const cards=[];
  if(!node.telemetry){
    note=msg("Нет свежего замера. История сохранена.");
  }else if(sample.format==='status'){
    note=msg("Последние запросы по ключу узла. История показывает, как менялась эта выборка.");
    cards.push(stat(msg("В работе"),number(g.active),msg("Сейчас")),
      stat(msg("Запросы"),number(g.records),msg("Завершено")+' · '+number(g.completed)),
      stat(msg("Ошибки HTTP"),number(g.errors),msg("Доля ошибок")+' · '+pct(g.completed?g.errors/g.completed:null)),
      stat(msg("Ответ"),ms(g.p95_ms),g.p50_ms!=null?msg("Медиана ·")+' '+ms(g.p50_ms):'','','p95'));
  }else if(sample.format==='prometheus'){
    note=msg("Значения счётчиков и датчиков всего узла.");
  }else{
    if(g.busy!=null||g.lanes!=null||g.queued!=null)cards.push(stat(msg("Лейны"),number(g.busy)+' / '+number(g.lanes),msg("Занято · в очереди")+" "+number(g.queued)));
    if(ratio!=null||g.kv_ratio!=null)cards.push(stat(msg("Кеш префикса"),pct(ratio),msg("Активный KV ·")+" "+pct(g.kv_ratio)));
    if(g.decode_tps!=null||g.prompt_tps!=null)cards.push(stat(msg("Скорость"),number(g.decode_tps)+" "+msg("ток/с"),msg("Префилл ·")+" "+number(g.prompt_tps)+" "+msg("ток/с")));
    if(g.ttft_ms!=null||g.queue_ms!=null)cards.push(stat(msg("Первый токен"),ms(g.ttft_ms),msg("Очередь ·")+" "+ms(g.queue_ms)));
  }
  return '<section class="sheet telemetry" data-node="'+esc(node.id)+'"><div class="detailAction"><h2>'+esc(name)+'</h2>'+
    code(node.telemetry?msg("{n} с назад").replace('{n}',number(sample.age_secs)):msg("Нет данных"))+'</div><p>'+note+'</p>'+
    (g.queued!=null||g.queue_ms!=null||history?.metrics?.queued||history?.metrics?.queue_ms?
      '<p class="help">'+msg("Очередь общая для всего узла. Фильтр клиента на неё не влияет.")+'</p>':'')+
    '<div class="stats reportStats">'+cards.join('')+'</div><div class="nodeHistory"><div class="detailAction"><h3></h3>'+
    '<select class="ui-control" aria-label="'+esc(msg("Метрика на графике")+' · '+name)+'"></select></div><div class="nodePlot"></div></div>'+
    '<div class="readings">'+(node.telemetry?telemetryDetails(sample):'')+'</div></section>';
}
const charts={
  ...Object.fromEntries(Object.entries(priceMetrics).map(([field,[title]])=>[field,[title+' · USD',usd]])),
  model_calls:[msg("Вызовы модели"),number],attempts:[msg("Попытки"),number],
  generations:[msg("Генерации"),number],model_success:[msg("Успешность модели"),pct],
  requests:[msg("Запросы"),number],errors:[msg("Ошибки и обрывы"),number],
  error_rate:[msg("Доля ошибок"),pct],
  cache_coverage:[msg("Запросы с данными о кеше"),pct],
  hit_rate:[msg("Попадания в кеш"),pct],p95_ms:[msg("Время ответа · p95"),elapsed],
  p50_ms:[msg("Время ответа · p50"),elapsed],
  gateway_p95_ms:[msg("ZATO за запрос")+' · p95',ms],gateway_p50_ms:[msg("ZATO за запрос")+' · p50',ms],
  gateway_ttft_p95_ms:[msg("ZATO до первого токена")+' · p95',ms],
  gateway_ttft_p50_ms:[msg("ZATO до первого токена")+' · p50',ms],
  gateway_ms_per_1k_events:[msg("ZATO на 1000 событий"),ms],
  upstream_p95_ms:[msg("Ожидание узла · p95"),ms],upstream_p50_ms:[msg("Ожидание узла · p50"),ms],
  ttfb_ms:[msg("Первый байт · p50"),ms],
  ttft_p95_ms:[msg("Первый токен SSE · p95"),ms],
  ttft_ms:[msg("Первый токен SSE · p50"),ms],input:[msg("Входные токены"),number],
  output:[msg("Выходные токены"),number],cached:[msg("Токены из кеша"),number]
};
// Each additional chart uses the sum and count of that metric, not all requests.
const averages={
  long_input:[msg("Вход от 4096 токенов"),pct],
  prompt_tokens:[msg("Средний вход в токенах"),number],
  'gufo.queue_ms':[msg("Очередь, мс"),ms],
  'gufo.completion_tokens_per_second':[msg("Генерация, ток/с"),n=>number(n)+' '+msg('ток/с')],
  'gufo.prompt_tokens_per_second':[msg("Префилл, ток/с"),n=>number(n)+' '+msg('ток/с')],
  'service.rtf':['RTF',n=>timeFmt.format(n)],
  'service.audio_seconds':[serviceMetrics.audio_seconds,n=>number(n)+' '+msg('с')],
  ...Object.fromEntries(Object.entries(serviceMetrics).filter(([id])=>id.endsWith('_ms'))
    .map(([id,title])=>['service.'+id,[title,ms]]))
};
function chartChoices(data,selected){
  const main=Object.entries(charts).filter(([field])=>!priceMetrics[field]||data.total.cost?.[field]!=null||field===selected)
    .map(([field,[title]])=>[field,title]);
  const measured=Object.entries(averages).filter(([field])=>data.metrics[field]||field===selected)
    .map(([field,[title]])=>[field,title]);
  return options(main)+(measured.length?'<optgroup label="'+msg("Среднее за запрос")+'">'+options(measured)+'</optgroup>':'');
}
const stamp=(at,step)=>new Date(at).toLocaleString(uiLocale,step>=86400000?
  {day:'2-digit',month:'2-digit',year:'2-digit'}:step<24*3600000/30?
  {hour:'2-digit',minute:'2-digit'}:{day:'2-digit',month:'2-digit',hour:'2-digit',minute:'2-digit'});
const interval=step=>step>=86400000?number(step/86400000)+" "+msg("дн."):
  step>=3600000?number(step/3600000)+" "+msg("ч"):number(step/60000)+" "+msg("мин");
function eventLabel(e){
  const title=e.action==='deployment.settings'?msg("Настройки узла"):
    e.action==='deployment.drain'?msg("Вывод узла"):msg("Смена пакета");
  return [title+' #'+e.revision,e.node,e.max_inflight?msg("Параллельно")+' '+e.max_inflight:'',
    e.timeout_secs?msg("Таймаут")+' '+e.timeout_secs+' '+msg("с"):''].filter(Boolean).join(' · ');
}
function chart(report,field) {
  const events=new Map(),markers=[];
  for(const e of report.events||[]){
    const i=Math.floor((e.at-report.start)/report.step);
    if(!events.has(i))events.set(i,[]);
    events.get(i).push(eventLabel(e));
    markers[i]='#'+e.revision;
  }
  const [title,format]=charts[field]||averages[field];
  const values=report.series.map((row,i)=>{
    if(!row.requests&&(row.quality?.lost||report.covered_ms[i]<report.step))return null;
    if(row.work_samples<row.requests&&['model_calls','attempts','generations','model_success'].includes(field))return null;
    if(field==='error_rate')return row.requests?row.errors/row.requests:null;
    if(priceMetrics[field])return row.cost?.[field]??null;
    if(averages[field]){
      const [sum,count]=row.metrics?.[field]||[];
      return count?sum/count:null;
    }
    return field==='cached'&&!row.cache_samples?null:row[field];
  });
  const kind=format===pct?'area':
    ['requests','errors','attempts','model_calls','generations','input','output','cached'].includes(field)?'bars':'line';
  const peak=Math.max(...values.filter(Number.isFinite));
  const x=i=>stamp(report.start+i*report.step,report.step);
  const samples=row=>priceMetrics[field]?row.cost?.[priceMetrics[field][1]]:
      field==='input'?row.metrics?.prompt_tokens?.[1]:field==='output'?row.metrics?.completion_tokens?.[1]:
      field==='ttfb_ms'?row.ttfb_samples:['p50_ms','p95_ms'].includes(field)?row.duration_samples:
      averages[field]?row.metrics?.[field]?.[1]:field==='model_success'?row.model_calls:field.startsWith('ttft')?row.ttft_samples:
      ['hit_rate','cached'].includes(field)?row.cache_samples:
      field.startsWith('gateway_ttft_')?row.gateway_ttft_samples:field==='gateway_ms_per_1k_events'?row.gateway_stream_samples:
      field.startsWith('gateway')?row.gateway_samples:field.startsWith('upstream')?row.upstream_samples:row.requests;
  const info=i=>{
    const n=values[i];
    const row=report.series[i];
    const count=samples(row);
    const q=row.quality;
    const quality=(q?.current?msg(" · текущий"):'')+
      (q?.lost?' · '+msg("Потери за период")+' '+number(q.lost):
        !q?.current&&report.covered_ms[i]<report.step?msg(" · неполные данные"):'')+
      (n!=null&&count>0&&count<(field.includes('p95')?100:20)?' · '+msg("Мало замеров"):'');
    const changes=events.get(i)||[];
    const note=changes.length?' · '+changes.slice(0,2).join(' · ')+(changes.length>2?' +'+(changes.length-2):''):'';
    const value=n==null?msg('Нет замеров'):field==='requests'?title+' · '+format(n):format(n);
    return x(i)+' – '+x(i+1)+' · '+value+
      (field!=='requests'&&row.requests?' · '+msg('Замеры')+' '+(n==null?0:count??0)+' / '+row.requests:'')+
      (field==='gateway_ms_per_1k_events'&&row.sse_events?' · '+msg("События SSE")+' '+number(row.sse_events):'')+quality+note;
  };
  const measured=values.some(Number.isFinite);
  const frame=seriesChart({label:title,kind,values,date:x,info,markers,quality:report.series.map(row=>row.quality?.state)});
  const peakRow=report.series[values.indexOf(peak)];
  const peakSamples=peakRow && field.includes('p95')?samples(peakRow):0;
  const body=frame+'<div class="ui-chart-caption"><span class="interval">'+
    msg("Интервал ·")+' '+interval(report.step)+
    '</span>'+(peakSamples?'<span>'+msg("Замеров на пике")+' · '+number(peakSamples)+'</span>':'')+
    '<p class="ui-chart-tip" role="status"></p></div>';
  return {body,peak:measured?msg("Пик")+' '+format(peak):'—'};
}
function plotPanel(id,heading){
  return '<div class="plot ui-chart"><div class="detailAction plotHead">'+heading+'<span></span></div>'+
    '<div class="plotBody" id="'+id+'"></div></div>';
}
function costSummary(t){
  const setup='<a href="#models">'+msg("Модели")+' → '+msg("Тарифы модели")+'</a>';
  if(!t.cost)return '<p class="help priceHelp">'+msg("Расходы")+' · '+msg("Нет данных")+' · '+setup+'</p>';
  const c=t.cost;
  const values=Object.entries(priceMetrics).map(([field,[title,count]])=>
    '<div><dt>'+title+'</dt><dd>'+esc(usd(c[field]))+'</dd><small>'+msg("Вызовы")+' · '+number(c[count])+' / '+number(t.model_calls)+'</small></div>').join('');
  const note=c.reference_only_calls?msg("Без местного тарифа экономия равна цене облака. Электричество и оборудование не учтены."):'';
  return '<section class="sheet spend"><div class="detailAction"><h2>'+msg("Оценка расходов")+'</h2>'+setup+
    '</div><dl>'+values+'</dl>'+(note?'<p class="help">'+note+'</p>':'')+'</section>';
}
function breakdown(data,prices=false) {
  const field=statsQuery.group;
  function row(title,s,metrics,footer=false){
    if(prices){
      const first=footer?'<th scope="row">'+title+'</th>':'<td>'+title+'</td>';
      return '<tr>'+first+Object.entries(priceMetrics).map(([field,[,count]])=>'<td>'+esc(usd(s.cost?.[field]))+
        '<small>'+number(s.cost?.[count]??0)+' / '+number(s.model_calls)+'</small></td>').join('')+'</tr>';
    }
    const seconds=metrics?.['service.audio_seconds']?.[0];
    const [sum,count]=metrics?.['service.rtf']||[];
    const audio=seconds>0?'<small>'+number(seconds)+' '+msg('с')+(count?' · RTF '+timeFmt.format(sum/count):'')+'</small>':'';
    const heading=footer?'<th scope="row">'+title+audio+'</th>':'<td>'+title+audio+'</td>';
    return '<tr>'+heading+'<td>'+number(s.requests)+'</td><td class="wide">'+number(s.errors)+'</td><td class="wide">'+number(s.input)+'</td>'+
      '<td class="wide">'+number(s.output)+'</td><td>'+pct(s.hit_rate)+'</td><td>'+esc(elapsed(s.p95_ms))+
      '<small class="compactTime">ZATO · '+ms(s.gateway_p95_ms)+'</small></td><td class="wide">'+ms(s.gateway_p95_ms)+'</td></tr>';
  }
  const rows=data.groups.map(({label,stats,metrics})=>{
    const name=esc(labelFor(data,field,label));
    const active=statsQuery.filters[field]===label;
    const title=label?'<button type="button" class="drill" data-field="'+field+'" data-label="'+esc(label)+
      '" aria-pressed="'+active+'">'+name+icon(active?'check':'funnel')+'</button>':name;
    return row(title,stats,metrics);
  }).join('');
  const total=data.groups_total||data.total;
  const title=data.group_count>data.groups.length?msg("Итого по всем группам"):msg("Итого");
  const footer=row(title,total,total.metrics||data.metrics,true);
  const columns=prices?Object.values(priceMetrics).map(([title])=>'<th>'+title+'</th>').join(''):
    "<th>"+msg("Вызовы")+"</th><th class=\"wide\">"+msg("Сбои")+"</th>"+
    "<th class=\"wide\">"+msg("Вход")+"</th><th class=\"wide\">"+msg("Выход")+"</th><th>"+msg("Кеш")+"</th><th>"+msg("Ответ p95")+"</th><th class=\"wide\">ZATO p95</th>";
  return (rows?'<table'+(prices?' class="costTable"':'')+'><thead><tr><th>'+dimensions[field]+'</th>'+columns+'</tr></thead><tbody>'+rows+'</tbody><tfoot>'+footer+'</tfoot></table>':
    "<p>"+msg("По выбранным условиям запросов пока нет.")+"</p>")+
    (data.group_count>data.groups.length?"<p>"+msg("Первые 200 групп из")+" "+number(data.group_count)+" "+msg("по числу запросов.")+"</p>":'');
}
function comparisonFilters(data){
  const chips=Object.entries(dimensions).filter(([field])=>statsQuery.filters[field])
    .map(([field,title])=>filterChip(field,title,labelFor(data,field,statsQuery.filters[field])));
  if(!chips.length)return '';
  return chips.join('')+(chips.length>1?'<button type="button" data-clear-filters>'+msg("Сбросить фильтры")+'</button>':'')+
    '<button type="button" data-show-charts>'+icon('arrow')+msg("К графикам")+'</button>';
}
function clearReportFilters(){
  statsQuery.filters={};
  return renderAnalytics();
}
function metricTable(metrics,active) {
  const totals=['realtime_sessions','realtime_errors','realtime_disconnects','preemptions','audio_seconds'];
  const counters=totals.flatMap(id=>{
    const value=metrics['service.'+id];
    return value?[[serviceMetrics[id],value[0]]]:[];
  });
  if(active?.total||metrics['service.realtime_sessions'])counters.unshift([msg("Сейчас в Realtime"),active?.total||0]);
  const summary=counters.length?'<section class="sheet"><h2>'+msg("Аудиомодели")+'</h2><dl>'+
    counters.map(([k,v])=>'<div class="detailAction"><dt>'+esc(k)+'</dt><dd>'+number(v)+'</dd></div>').join('')+'</dl></section>':'';
  const rows=Object.entries(metrics).filter(([k])=>!totals.some(id=>k==='service.'+id&&id!=='audio_seconds')).map(([k,[sum,count]])=>
    '<tr><td title="'+esc(k)+'">'+esc(metricNames[k]||k)+'</td><td>'+(k.endsWith('_ms')||k==='service.rtf'?timeFmt.format(sum/count):number(sum/count))+
    '</td><td>'+number(count)+'</td></tr>').join('');
  return summary+(rows?"<details class=\"sheet metricDetails\" id=\"extra\"><summary>"+msg("Подробные метрики ·")+" "+Object.keys(metrics).length+'</summary>'+
    "<table><thead><tr><th>"+msg("Показатель")+"</th><th>"+msg("Среднее")+"</th><th>"+msg("Замеры")+"</th></tr></thead><tbody>"+rows+'</tbody></table></details>':'');
}

const chartViews={heat:msg("Нагрузка"),models:msg("Модели"),latency:msg("Задержка")};
function analysisPanel(){
  const tabs=Object.entries(chartViews).map(([field,label])=>
    '<button type="button" value="'+field+'" aria-pressed="'+(field==='heat')+'">'+label+'</button>').join('');
  return '<section class="sheet analysis"><div class="detailAction"><h2></h2><vetka-segments id="chartView" aria-label="'+
    msg("Вид графика")+'">'+tabs+'</vetka-segments></div>'+
    '<div class="modelPick" hidden><select id="compareOp" class="ui-control" aria-label="'+msg("Операция")+'"></select>'+
    '<select id="compareMetric" class="ui-control" aria-label="'+msg("Метрика на графике")+'"></select></div>'+
    '<div id="analysisBody"></div></section>';
}
function heatView(data){
  const cells=Array(168).fill(0);
  const {hours,unplaced}=data.heatmap;
  // Whole UTC buckets cannot be split across a fractional local offset.
  const utc=hours.some(([at])=>new Date(at).getTimezoneOffset()%60!==0);
  for(const [at,n] of hours){
    const d=new Date(at);
    const day=utc?d.getUTCDay():d.getDay();
    cells[((day+6)%7)*24+(utc?d.getUTCHours():d.getHours())]+=n;
  }
  const zone=utc?'UTC':Intl.DateTimeFormat().resolvedOptions().timeZone;
  const note=unplaced?'<p class="warn">'+msg("Нет данных о часе запроса")+' · '+number(unplaced)+'</p>':'';
  return '<p>'+msg("Сумма за выбранный период")+' · '+esc(zone)+'</p>'+note+
    (hours.length?hourGrid(cells):'<p>'+msg("Нет замеров за период")+'</p>');
}
const stageNames={
  auth:msg("Проверка ключа"),upload:msg("Ожидание данных клиента"),inflate:msg("Распаковка запроса"),
  parse:msg("Разбор и проверка JSON"),routing:msg("Выбор узла"),serialize:msg("Подготовка запроса"),
  headers:msg("Ожидание заголовков узла"),connect:msg("В том числе подключение"),body:msg("Чтение ответа узла"),
  response:msg("Обработка ответа"),compress:msg("Сжатие ответа"),stream:msg("ZATO при передаче SSE"),downstream:msg("Паузы при выдаче потока")
};
function requestAdvice(v){
  const help={
    key_limit:msg("Заняты все места ключа. Проверьте активные запросы и параллельность ключа."),
    tenant_limit:msg("Достигнут общий лимит клиента. Проверьте остальные ключи."),
    invalid_request:msg("Сверьте формат и параметры с каталогом модели."),
    no_eligible_offering:msg("Проверьте маршрут с тем же ключом и моделью."),
    outside_hours:msg("Проверьте расписание узла."),
    operation_forbidden:msg("Проверьте разрешённые операции ключа."),
    model_not_found:msg("Выберите модель из каталога этого ключа."),
    stream_unsupported:msg("Отключите потоковый режим."),
    media_unsupported:msg("Проверьте тип вложения и формат ответа."),
    incomplete:msg("Не получен полный ответ. Проверьте этап обрыва перед повтором."),
    upstream_timeout:msg("Узел мог принять запрос. Проверьте результат перед повтором."),
    provider_unavailable:msg("Проверьте состояние узла и время следующей попытки.")
  };
  if(v.outcome==='operator_stopped')return msg("Соединение закрыто оператором. Остановка вычислений не подтверждена.");
  if(v.outcome==='disconnected'&&v.cancel_requested)return msg("Клиент отключился. Остановка вычислений не подтверждена.");
  return Object.hasOwn(help,v.outcome)?help[v.outcome]:'';
}
function requestDiagnostics(v){
  const issues=(v.rejected||[]).map(([reason,id])=>nodeLabel(id)+' · '+reasonText(reason));
  if(v.failure)issues.unshift(reasonText(v.failure));
  const advice=requestAdvice(v);
  const alert=(advice?'<p class="inset">'+esc(advice)+'</p>':'')+issues.map(text=>'<p class="warn">'+esc(text)+'</p>').join('');
  const times={...v.stage_ms,stream:v.gateway_stream_ms};
  const codec=name=>name==="br"?"Brotli":name==="gzip"?"gzip":null;
  const encoding={inflate:codec(v.encoding),compress:codec(v.response_encoding)};
  const rows=Object.entries(stageNames).filter(([k])=>Number.isFinite(times[k])).map(([k,title])=>
    [encoding[k]?title+' · '+encoding[k]:title,ms(times[k])]);
  if(v.upstream_status!=null)rows.push([msg("Узел")+' · HTTP',v.upstream_status]);
  if(v.retry_after_secs!=null)rows.push(['Retry-After',number(v.retry_after_secs)+' '+msg('с')]);
  if(v.wire_bytes!=null)rows.push([msg("Сжатый запрос, байт"),number(v.wire_bytes)]);
  if(v.wire_output_bytes!=null)rows.push([msg("Сжатый ответ, байт"),number(v.wire_output_bytes)]);
  if(v.input_bytes!=null)rows.push([msg("Вход, байт"),number(v.input_bytes)]);
  if(v.sse_full_parse!=null)rows.push([msg("Полный разбор SSE"),number(v.sse_full_parse)]);
  return alert+(rows.length?'<details class="metricDetails requestStages"><summary>'+msg("Время по этапам")+
    '</summary><dl>'+detailRows(rows)+'</dl></details>':'');
}
function stageTable(stages){
  const rows=Object.entries(stageNames).filter(([key])=>stages?.[key]?.samples).map(([key,title])=>{
    const row=stages[key];
    return '<tr><td>'+title+'<small>'+msg("Замеры")+' · '+number(row.samples)+'</small></td>'+
      [50,95,99].map(p=>'<td>'+timeFmt.format(row['p'+p+'_ms'])+'</td>').join('')+'</tr>';
  });
  return rows.length?'<div class="stageTable"><table><thead><tr><th>'+msg("Длительность")+', '+msg("мс")+
    '</th><th>p50</th><th>p95</th><th>p99</th></tr></thead><tbody>'+rows.join('')+'</tbody></table></div>':'';
}
function failureSummary(counts){
  const rows=Object.entries(counts||{}).sort((a,b)=>b[1]-a[1]);
  if(!rows.length)return '';
  return '<h3>'+msg("Причины сбоев")+'</h3><dl>'+detailRows(rows.map(([k,n])=>[reasonText(k),number(n)]))+
    '</dl><p>'+msg("У одного запроса может быть несколько причин отказа.")+'</p>';
}
function latencyView(data){
  const stages={
    gateway_ms:msg("Обработка в ZATO, мс"),upstream_ms:msg("Ожидание узла с сетью, мс"),
    'gufo.queue_ms':nodeMetrics.queue_ms,'gufo.prefill_ms':nodeMetrics.prefill_ms,'gufo.decode_ms':nodeMetrics.decode_ms,
    ...Object.fromEntries(['api_queue_ms','normalize_ms','vad_ms','decode_ms','diarization_ms','embedding_ms']
      .map(k=>['service.'+k,serviceMetrics[k]]))
  };
  const rows=[];
  for(const [key,title] of Object.entries(stages)){
    const [sum,n]=data.metrics[key]||[];
    if(n)rows.push({title,value:sum/n,note:msg("Замеры")+' · '+number(n)});
  }
  const table=stageTable(data.total.stages);
  if(!rows.length)return table||'<p>'+msg("Нет замеров за период")+'</p>';
  return '<p>'+msg("Среднее по замерам каждого этапа. Время сервиса входит в ожидание узла.")+'</p>'+metricBars(rows,ms)+table;
}
function setChoices(field,entries){
  const html=options(entries);
  if(field.lastMarkup===html)return;
  const previous=field.value;
  field.innerHTML=html;
  field.lastMarkup=html;
  if(entries.some(([key])=>key===previous))field.value=previous;
}
function performanceView(data){
  if(!data.performance.length)return '<p>'+msg("Нет успешных вызовов модели за период.")+'</p>';
  const op=$('compareOp'),metric=$('compareMetric');
  const ops=[...new Set(data.performance.map(m=>m.operation))];
  setChoices(op,ops.map(id=>[id,textOperations[id]?.[0]||id]));
  const models=data.performance.filter(m=>m.operation===op.value);
  const choices=[['p95_ms',charts.p95_ms[0]],['p50_ms',charts.p50_ms[0]]];
  if(models.some(m=>m.generation?.[1]))choices.push(['generation',msg("Генерация, ток/с")]);
  setChoices(metric,choices);
  const speed=metric.value==='generation';
  const rows=[];
  for(const m of models){
    const n=speed?m.generation?.[1]:m.calls;
    const value=speed?m.generation?.[0]/n:m[metric.value];
    if(!n||!Number.isFinite(value))continue;
    const version=m.revision&&models.some(other=>other.model===m.model&&other.revision!==m.revision)?' · '+m.revision:'';
    rows.push({title:m.model+version,value,note:(speed?msg('Замеры'):msg('Вызовы'))+' · '+number(n)});
  }
  rows.sort((a,b)=>speed?b.value-a.value:a.value-b.value);
  const format=speed?n=>number(n)+' '+msg('ток/с'):elapsed;
  const max=Math.max(...rows.map(r=>r.value),0)||1;
  const more=rows.length>8?'<details class="metricDetails"><summary>'+msg("Ещё")+' · '+(rows.length-8)+
    '</summary>'+metricBars(rows.slice(8),format,max)+'</details>':'';
  return '<p>'+msg("Успешные вызовы одной операции. Учитывается фактическая модель.")+'</p>'+
    (data.performance_truncated?'<p>'+msg("Показаны 200 самых частых сочетаний модели, версии и операции.")+'</p>':'')+
    metricBars(rows.slice(0,8),format,max)+more;
}
function drawAnalysis(data,update){
  const menu=$('chartView'),panel=menu.closest('section'),body=$('analysisBody');
  const draw=()=>{
    const field=menu.querySelector('[aria-pressed=true]').value;
    panel.querySelector('h2').textContent={heat:msg("Запросы по часам"),models:msg("Скорость моделей"),latency:msg("Время по этапам")}[field];
    panel.querySelector('.modelPick').hidden=field!=='models'||!data.performance.length;
    const expanded=body.querySelector('details')?.open;
    update(body,({heat:heatView,models:performanceView,latency:latencyView})[field](data));
    if(expanded&&body.querySelector('details'))body.querySelector('details').open=true;
  };
  menu.onclickChart=draw;
  $('compareOp').onchange=$('compareMetric').onchange=draw;
  draw();
}

const serviceCharts={
  load_ratio:msg("Загрузка лейнов"),busy:nodeMetrics.busy,queued:msg("Длина очереди"),
  kv_ratio:msg("Использование KV-кеша"),active:msg("В работе"),error_ratio:msg("Доля ошибок в выборке"),
  p95_ms:msg("Время ответа в выборке · p95"),p50_ms:msg("Время ответа в выборке · p50"),
  records:msg("Записей в выборке"),errors:msg("Ошибки HTTP"),completed:msg("Завершено"),
  decode_tps:nodeMetrics.decode_tps,prompt_tps:nodeMetrics.prompt_tps,queue_ms:nodeMetrics.queue_ms,
  ttft_ms:nodeMetrics.ttft_ms,decode_ms:nodeMetrics.decode_ms,prefill_ms:nodeMetrics.prefill_ms
};
function nodeHistory(card,report,history,update){
  const section=card.querySelector('.nodeHistory'),select=section.querySelector('select');
  const metrics=history?.metrics||{};
  const keys=[...new Set([...Object.keys(serviceCharts),...Object.keys(metrics)])].filter(k=>Object.hasOwn(metrics,k));
  const title=k=>k.startsWith('rate.')?(nodeMetrics[k.slice(5)]||k.slice(5))+' / '+msg('с'):
    serviceCharts[k]||nodeMetrics[k]||k.replace(/^prom\./,'');
  const period=periods.find(([h])=>Number(h)===statsQuery.hours)[1];
  section.querySelector('h3').textContent=msg("История")+(language==='ru'?' '+period.toLowerCase():' · '+period);
  select.hidden=!keys.length;
  setChoices(select,keys.map(k=>[k,title(k)]));
  select.onchange=()=>{
    const key=select.value;
    const format=key.endsWith('_ratio')?pct:key.endsWith('_ms')?ms:number;
    const date=i=>stamp(report.start+i*report.step,report.step);
    select.title=key?title(key):'';
    const html=!key&&snapshot.logging?.node_history===false?'<p>'+msg("История отключена в настройках журнала.")+'</p>':
      key?historyChart(metrics[key],title(key),format,date,format===pct):'<p>'+msg("Нет замеров за период")+'</p>';
    update(section.querySelector('.nodePlot'),html);
  };
  select.onchange();
}

function filterBar(report) {
  const box=(label,id,items,selected)=>'<label>'+label+'<select id="'+id+'" class="ui-control">'+options(items,selected)+'</select></label>';
  const fields=Object.entries(dimensions).map(([field,title])=>{
      const selected=statsQuery.filters[field]||'';
      const ids=new Set(report.filters[field]||[]);
      if(field==='node'){
        for(const node of snapshot.nodes)if(node.telemetry||Object.hasOwn(report.node_history||{},node.id))ids.add(node.id);
      }
      if(selected)ids.add(selected);
      const entries=Array.from(ids,id=>[id,labelFor(report,field,id)]);
      if(field==='key_id')entries.sort((a,b)=>a[1].localeCompare(b[1],uiLocale,{numeric:true}));
      return box(title,'by-'+field,[['',msg("Все")],...entries],selected);
    });
  const extra=Object.keys(dimensions).slice(5).some(k=>statsQuery.filters[k]);
  return box(msg("Период"),'period',periods,String(statsQuery.hours))+fields.slice(0,5).join('')+
    '<details id="moreFilters"'+(extra?' open':'')+'><summary>'+msg("Провайдер")+' · '+msg("Операция, назначение, версия и итог")+'</summary>'+
    '<div>'+fields.slice(5).join('')+'</div></details>';
}
function workSummary(t){
  const values=[[msg('Вызовы модели'),number(t.model_calls)],[msg('Попытки'),number(t.attempts)],
    [msg('Генерации'),number(t.generations)],[msg('Успешность модели'),pct(t.model_success)]];
  const missing=t.requests-t.work_samples;
  return (t.work_samples?'<div class="workCounts">'+values.map(([k,v])=>'<span>'+k+' <strong>'+v+'</strong></span>').join('')+'</div>':'')+
    (missing?'<p class="help">'+msg('Без детализации в старой истории ·')+' '+number(missing)+'</p>':'');
}
function drawReport(data) {
  const t=data.total;
  const cached=t.cache_samples?[number(t.cached)+' / '+number(t.cache_input)+" "+msg("токенов"),
    msg("Замеры")+' · '+pct(t.cache_coverage)]:[];
  const warning=(data.lost?'<p class="warn">'+msg("Потери за период")+' · '+number(data.lost)+'</p>':
    data.dropped?"<p class=\"warn\">"+msg("За время работы потеряно записей ·")+" "+number(data.dropped)+'</p>':'')+
    (data.filters_truncated?"<p class=\"warn\">"+msg("В списках доступно до 1 000 последних значений.")+"</p>":'');
  const samples=count=>msg("Замеры")+' · '+number(count);
  const timing=(label,p95,p50,count,id='',format=ms)=>stat(label,format(p95),count?
    [p50!=null?msg("Медиана ·")+" "+format(p50):'',samples(count)]:[],id,'p95');
  const summary='<section class="stats reportStats">'+stat(msg("Запросы"),number(t.requests),msg("Сбои и обрывы ·")+" "+number(t.errors),'requestCount')+
    stat(msg('Доля попаданий в кеш'),pct(t.hit_rate),cached,'hitRate')+
    stat(msg("До первого байта"),ms(t.ttfb_ms),t.ttft_ms!=null?msg("Токен SSE · p50 ·")+" "+ms(t.ttft_ms):'','firstByte','p50')+
    timing(msg("Ответ"),t.p95_ms,t.p50_ms,t.duration_samples,'',elapsed)+
    timing(msg("Узел"),t.upstream_p95_ms,t.upstream_p50_ms,t.upstream_samples,'upstreamTime')+
    timing(msg("ZATO за запрос"),t.gateway_p95_ms,t.gateway_p50_ms,t.gateway_samples,'gatewayTime')+
    timing(msg("ZATO до первого токена"),t.gateway_ttft_p95_ms,t.gateway_ttft_p50_ms,t.gateway_ttft_samples,'gatewayFirst')+
    stat(charts.gateway_ms_per_1k_events[0],ms(t.gateway_ms_per_1k_events),t.sse_events?
      [msg("События SSE")+' · '+number(t.sse_events),samples(t.gateway_stream_samples)]:[],'gatewayRate')+
    '</section>'+workSummary(t);
  const notes='<p class="help">'+msg("Повторы отправки считаются попытками. Опрос статуса и скачивание не запускают модель. Генерации учитывают готовые ответы, аудио, изображения и впервые завершённые музыкальные задания.")+'</p>'+
    "<p class=\"help\">"+msg("ZATO учитывает обработку и проксирование без ожидания клиента и узла.")+" "+
    msg("Время до первого токена входит в общее время ZATO. Затраты на 1 000 событий SSE учитывают только передачу потока.")+" "+
    msg("Ожидание узла включает сеть и все попытки. Для WebSocket измерено только подключение.")+" "+
    msg("Процентили рассчитаны отдельно, складывать их нельзя.")+"</p>"+
    "<p class=\"help\">"+msg("Кеш — доля входных токенов из кеша. Счётчик получен для")+" "+t.cache_samples+
    " "+msg("из")+" "+t.requests+" "+msg("запросов. Полный учёт токенов ·")+" "+t.complete+" "+msg("из")+" "+t.requests+'.</p>';
  const root=$('report');
  if(!$('chooseMetric')){
    const tabs=Object.entries(dimensions).map(([id,title])=>
      '<button type="button" value="'+id+'" data-group="'+id+'" aria-pressed="'+(statsQuery.group===id)+'">'+title+'</button>').join('');
    const chooser='<select class="ui-control" id="chooseMetric" aria-label="'+msg("Метрика на графике")+'"></select>';
    root.innerHTML='<div data-part="warning"></div><div data-part="summary"></div><details class="sheet insights"><summary>' + msg("Что изменилось и где задержка") + '</summary><div data-part="insights"></div><details><summary>' + msg("Как читать показатели") + '</summary><div data-part="notes"></div></details></details>'+
      '<div data-part="cost"></div><section class="sheet plots">'+plotPanel('requestsPlot','<h3>'+charts.requests[0]+'</h3>')+
      plotPanel('cachePlot','<h3>'+charts.hit_rate[0]+'</h3>')+plotPanel('thirdPlot',chooser)+'</section>'+
      "<section class=\"sheet split\"><div class=\"detailAction\"><h2>"+msg("Сравнение")+"</h2>"+
      "<vetka-segments aria-label=\""+msg("Группировать по")+"\">"+tabs+'</vetka-segments></div>'+
      '<div class="comparisonTools"><div data-part="filters" class="comparisonFilters"></div>'+
      '<select hidden class="ui-control" id="compareView" aria-label="'+msg("Сравнение")+'">'+
      options([['traffic',msg("Запросы")],['prices',msg("Расходы")]])+'</select></div><div data-part="groups"></div></section>'+
      '<details class="sheet cacheCompare" hidden><summary>'+msg("Кеш по приложениям")+'</summary>'+
      '<label>'+msg("Модель, узел и размер входа")+'<select class="ui-control" id="cacheBand"></select></label>'+
      '<div data-part="cacheRows"></div></details>'+analysisPanel()+'<div data-part="metrics"></div><div data-part="nodes"></div>'+
      "<p class=\"help\">"+msg("Статистика хранится 2 года независимо от журнала. Прочерк означает, что замеров нет.")+"</p>";
    root.querySelector('vetka-segments').addEventListener('select-option',e=>{
      statsQuery.group=e.detail;
      renderAnalytics();
    });
    $('chartView').addEventListener('select-option',()=> $('chartView').onclickChart());
    bindChartHints(root);
    root.onclick=e=>{
      if(e.target.closest('[data-show-charts]')){
        const plots=root.querySelector('.plots');
        plots.tabIndex=-1;
        plots.focus({preventScroll:true});
        plots.scrollIntoView({block:'start'});
        return;
      }
      if(e.target.closest('[data-clear-filters]'))return clearReportFilters();
      const remove=e.target.closest('[data-remove-filter]');
      if(remove){
        delete statsQuery.filters[remove.dataset.removeFilter];
        return renderAnalytics();
      }
      const drill=e.target.closest('.split tbody tr')?.querySelector('.drill');
      if(!drill||drill.dataset.field!==statsQuery.group)return;
      if(!e.target.closest('.drill')&&window.getSelection()?.toString())return;
      const {field,label}=drill.dataset;
      if(statsQuery.filters[field]===label)delete statsQuery.filters[field];
      else statsQuery.filters[field]=label;
      if($('by-'+field).closest('details'))$('moreFilters').open=true;
      renderAnalytics();
    };
  }
  const part=name=>root.querySelector('[data-part="'+name+'"]');
  const update=(el,html)=>{
    if(el.lastMarkup===html)return;
    const bar=document.activeElement;
    const index=el.contains(bar)&&bar.matches('[data-info]')?[...el.querySelectorAll('[data-info]')].indexOf(bar):-1;
    el.innerHTML=html;
    el.lastMarkup=html;
    if(index>=0){
      const bars=el.querySelectorAll('[data-info]');
      const current=bars[index]||bars[bars.length-1];
      if(current){
        el.querySelector('[data-info][tabindex="0"]').tabIndex=-1;
        current.tabIndex=0;
        current.focus({preventScroll:true});
      }
    }
  };
  const marks=data.events?.length?'<p class="help configurationKey">'+msg("Треугольники отмечают изменения конфигурации.")+
    (data.events_truncated?' '+msg("Показаны последние 200 изменений."):'')+'</p>':'';
  const unavailable=data.node_history===null?'<p class="warn">'+msg("История узлов временно недоступна.")+'</p>':'';
  const missing=data.node_dropped?'<p class="warn">'+msg("Пропущено замеров узлов")+' · '+number(data.node_dropped)+'</p>':'';
  update(part('warning'),warning+unavailable+missing+marks);
  update(part('summary'),summary);
  update(part('cost'),costSummary(t));
  update(part('notes'),notes);
  renderCache(data,part('cacheRows'));
  update(part('insights'),insights(data)+failureSummary(t.failure_counts));
  function drawPlot(id,field){
    const el=$(id),{peak,body}=chart(data,field);
    el.parentElement.querySelector('.plotHead span').textContent=peak;
    update(el,body);
  }
  drawPlot('requestsPlot','requests');
  drawPlot('cachePlot','hit_rate');
  const choose=$('chooseMetric');
  const selected=choose.value||(t.gateway_samples?'gateway_p95_ms':'p95_ms');
  const choices=chartChoices(data,selected);
  if(choose.lastMarkup!==choices){
    choose.innerHTML=choices;
    choose.value=selected;
    choose.lastMarkup=choices;
  }
  choose.onchange=()=>{
    choose.title=choose.selectedOptions[0].textContent;
    drawPlot('thirdPlot',choose.value);
  };
  choose.onchange();
  const focused=document.activeElement;
  update(part('filters'),comparisonFilters(data));
  const view=$('compareView');
  view.hidden=!(data.groups_total||t).cost;
  view.onchange=()=>update(part('groups'),breakdown(data,!view.hidden&&view.value==='prices'));
  view.onchange();
  if(!focused.isConnected&&focused.matches('.drill,[data-remove-filter],[data-clear-filters]')){
    const next=[...part('groups').querySelectorAll('.drill')].find(el=>
      el.dataset.field===focused.dataset.field&&el.dataset.label===focused.dataset.label);
    (next||root.querySelector('[data-group][aria-pressed=true]')).focus({preventScroll:true});
  }
  drawAnalysis(data,update);
  const expanded=$('extra')?.open;
  update(part('metrics'),metricTable(data.metrics,data.active_realtime));
  if($('extra'))$('extra').open=!!expanded;
  const history=data.node_history||{};
  const nodes=snapshot.nodes.filter(n=>(n.telemetry||Object.hasOwn(history,n.id))&&(!statsQuery.filters.node||statsQuery.filters.node===n.id));
  const existing=new Map(Array.from(part('nodes').children,el=>[el.dataset.node,el]));
  for(const node of nodes){
    const old=existing.get(node.id);
    existing.delete(node.id);
    const series=Object.hasOwn(history,node.id)?history[node.id]:null;
    const html=nodeSummary(node,series);
    if(!old){
      part('nodes').insertAdjacentHTML('beforeend',html);
      nodeHistory(part('nodes').lastElementChild,data,series,update);
      continue;
    }
    nodeHistory(old,data,series,update);
    const template=document.createElement('template');
    template.innerHTML=html;
    const fresh=template.content.firstElementChild;
    for(const selector of ['h2','.detailAction code','p','.stats']){
      update(old.querySelector(selector),fresh.querySelector(selector).innerHTML);
    }
    const readings=old.querySelector('.readings'),incoming=fresh.querySelector('.readings');
    if(readings.children.length!==incoming.children.length){
      readings.replaceChildren(...incoming.children);
    }else{
      for(const [i,details] of [...readings.children].entries()){
        for(const tag of ['summary','dl'])update(details.querySelector(tag),incoming.children[i].querySelector(tag).innerHTML);
      }
    }
  }
  for(const el of existing.values())el.remove();
}

async function renderAnalytics() {
  const id=++reportId;
  if(!$('report'))$('view').innerHTML='<div id="reportFilters"></div><p id="reportError" class="warn" role="alert" hidden></p>'+
    "<div id=\"report\"><p>"+msg("Загружаем статистику…")+"</p></div>";
  const root=$('report');
  root.setAttribute('aria-busy','true');
  try {
    const data=await api(admin+'analytics',statsQuery.filters[statsQuery.group]?
      {...statsQuery,include_other_groups:true}:statsQuery);
    if(id!==reportId||!root.isConnected)return;
    const bar=$('reportFilters');
    const next=filterBar(data);
    if(!bar.children.length){
      bar.innerHTML=next;
      bar.onchange=e=>{
        if(e.target.id==='period')statsQuery.hours=Number(e.target.value);
        else {
          const field=e.target.id.slice(3);
          if(e.target.value)statsQuery.filters[field]=e.target.value;
          else delete statsQuery.filters[field];
        }
        renderAnalytics();
      };
    }else if(bar.lastMarkup!==next){
      const template=document.createElement('template');
      template.innerHTML=next;
      for(const field of template.content.querySelectorAll('select')){
        const live=$(field.id);
        if(live.innerHTML!==field.innerHTML)live.innerHTML=field.innerHTML;
        live.value=field.value;
      }
    }
    bar.lastMarkup=next;
    $('reportError').hidden=true;
    drawReport(data);
  }catch{
    if(id===reportId&&root.isConnected){
      if(!$('chooseMetric'))root.replaceChildren();
      $('reportError').textContent=msg("Не удалось обновить статистику. Повторите запрос.");
      $('reportError').hidden=false;
    }
  }finally{
    if(id===reportId)root.removeAttribute('aria-busy');
  }
}

function insights(data){
  const c=data.comparison,t=data.total;
  const coverage=data.covered_ms.reduce((a,b)=>a+b,0)/(data.end-data.start);
  const mean=(metrics,id)=>{
    const sample=metrics[id];
    return sample?.[1]?sample[0]/sample[1]:null;
  };
  const queue=mean(data.metrics,'gufo.queue_ms')??mean(data.metrics,'service.api_queue_ms');
  const selected=snapshot.nodes.find(n=>n.id===statsQuery.filters.node);
  const load=selected?'<p>'+msg("Сейчас занято на узле")+' · '+selected.inflight+' / '+selected.max_inflight+'</p>':'';
  const slower=data.lost||coverage<.95||Math.min(t.gateway_samples,t.upstream_samples)<100?'':t.upstream_p95_ms>=2*t.gateway_p95_ms&&t.upstream_p95_ms>=10?
    msg("Дольше всего занимает ожидание узла. Проверьте очередь, сеть и размер запроса."):
    t.gateway_p95_ms>=2*t.upstream_p95_ms&&t.gateway_p95_ms>=10?
      msg("Задержка выше в ZATO. Проверьте нагрузку шлюза."):'';
  const timeline=(data.events||[]).slice(0,5).map(e=>'<p>'+esc(stamp(e.at,3600000)+' · '+eventLabel(e))+'</p>').join('');
  const details=timeline+(slower?'<p><strong>'+slower+'</strong></p>':'')+load+
    '<p>'+msg("Время наблюдения")+' · '+pct(coverage)+'</p>'+
    (t.requests?'<p>'+msg('Замеры')+' · '+msg('Кеш')+' '+t.cache_samples+' / '+t.requests+
      ' · TTFT '+t.ttft_samples+' / '+t.requests+'</p>':'')+
    (queue!=null?'<p>'+msg("Среднее в очереди")+' · '+ms(queue)+'</p>':'')+
    (t.ttft_samples?'<p>TTFT · p95 · '+ms(t.ttft_p95_ms)+'</p>':'');
  const labels=[
    ['requests',msg('Запросы'),number],['p95_ms',msg('Ответ · p95'),elapsed],
    ['gateway_p50_ms',charts.gateway_p50_ms[0],ms],['upstream_p50_ms',msg('Узел · p50'),ms],
    ['upstream_p95_ms',msg('Узел · p95'),ms],['gateway_p95_ms',charts.gateway_p95_ms[0],ms],
    ['ttft_p95_ms','TTFT · p95',ms],['queue',msg("Среднее в очереди"),ms],
    ['tokens',msg("Средний вход в токенах"),number],
    ['long',msg("Вход от 4096 токенов"),pct],
    ['cache_coverage',msg("Запросы с данными о кеше"),pct],
    ['hit_rate',msg('Кеш'),pct],['failures',msg("Доля ошибок"),pct]
  ];
  const stats=(totals,metrics)=>({...totals,failures:totals.requests?totals.errors/totals.requests:null,
    tokens:mean(metrics,'prompt_tokens'),long:mean(metrics,'long_input'),queue:mean(metrics,'gufo.queue_ms')??mean(metrics,'service.api_queue_ms')});
  if(!c)return details+'<p>'+msg("Для сравнения выберите период до 30 дней.")+'</p>';
  const after=stats(c.current,c.current_metrics),before=stats(c.previous,c.previous_metrics);
  const middle=(c.from+c.until)/2;
  if(!before.requests&&!after.requests&&!c.covered_ms.some(Boolean))
    return details+'<p>'+msg("Пока нет данных за два завершённых периода.")+'</p>';
  const complete=c.covered_ms.every(n=>n===middle-c.from)&&!c.lost?.some(Boolean);
  if(!before.requests&&(c.covered_ms[0]<middle-c.from||c.lost?.[0]))before.requests=null;
  if(!after.requests&&(c.covered_ms[1]<middle-c.from||c.lost?.[1]))after.requests=null;
  const format=n=>new Date(n).toLocaleString(uiLocale,{day:'numeric',month:'short',hour:'2-digit',minute:'2-digit'});
  const header='<p>'+msg("Завершённые периоды")+' · '+format(c.from)+' – '+format(middle)+'<br>'+format(middle)+' – '+format(c.until)+'</p>';
  const ok=complete&&Math.min(before.requests,after.requests)>=20;
  const diff=labels.flatMap(([field,label,fmt])=>{
    const a=before[field],b=after[field];
    if(a==null&&b==null)return [];
    const samples=field==='ttft_p95_ms'?'ttft_samples':field==='hit_rate'?'cache_samples':
      field.startsWith('upstream')?'upstream_samples':field.startsWith('gateway')?'gateway_samples':'requests';
    const alert=ok&&Math.min(before[samples],after[samples])>=(field.endsWith('_ms')?100:20)&&a!=null&&b!=null&&(field==='hit_rate'?a-b>=0.1:field==='failures'?b-a>=0.05:
      field.endsWith('_ms')&&b>=1.25*a&&b-a>=10);
    return ['<div><dt>'+label+'</dt><dd'+(alert?' class="warn"':'')+'>'+
      esc(fmt(a))+' → '+esc(fmt(b))+(alert?' ⚠':'')+'</dd></div>'];
  });
  const hint=ok?msg("Отмечены рост задержки от 25% и 10 мс, рост ошибок от 5 п. п. и падение кеша от 10 п. п."):
    msg("Для подсветки нужны два полных периода. Минимум 20 наблюдений в каждом, для p95 — 100.");
  const reasons=ok?diagnosis(before,after,c):[];
  return (reasons.length?'<p><strong>'+msg("Гипотезы")+'</strong> · '+reasons.join(' ')+'</p>':'')+details+header+'<dl>'+diff.join('')+'</dl><p class="help">'+hint+'</p>';
}

function diagnosis(before,after,comparison){
  const reasons=[];
  const increased=(a,b)=>a!=null&&b!=null&&b>=1.25*a&&b-a>=10;
  if(Math.min(before.gateway_samples,after.gateway_samples)>=100&&
      increased(before.gateway_p95_ms,after.gateway_p95_ms))
    reasons.push(msg("Выросло время внутри ZATO. Проверьте загрузку шлюза."));
  if(Math.min(before.upstream_samples,after.upstream_samples)>=100&&
      increased(before.upstream_p95_ms,after.upstream_p95_ms))
    reasons.push(msg("Дольше ждём узел. Проверьте сеть и общую очередь узла."));
  if(Math.min(comparison.previous_metrics.prompt_tokens?.[1]||0,comparison.current_metrics.prompt_tokens?.[1]||0)>=20&&
      before.tokens>0&&after.tokens>=1.25*before.tokens)
    reasons.push(msg("Вход стал длиннее. Сравните размер контекста и долю кеша."));
  if(Math.min(comparison.previous_metrics.long_input?.[1]||0,comparison.current_metrics.long_input?.[1]||0)>=20&&
      after.long-before.long>=.1)
    reasons.push(msg("Выросла доля запросов с длинным входом."));
  return reasons;
}

// Only compare measured calls on the same operation, destination, revision,
// deployment and input-size band. Unknown cache counters never become misses.
function renderCache(data,body){
  const select=$('cacheBand'),panel=select.closest('details'),groups=new Map();
  for(const row of data.cache_comparison||[]){
    const id=JSON.stringify([row.operation,row.model,row.revision,row.node,row.min_tokens]);
    if(!groups.has(id))groups.set(id,[]);
    groups.get(id).push(row);
  }
  panel.hidden=!groups.size;
  if(panel.hidden)return;
  const labels=[...groups].map(([id,[r]])=>{
    const ends={1:1023,1024:4095,4096:16383,16384:65535};
    const range=number(r.min_tokens)+(ends[r.min_tokens]?'–'+number(ends[r.min_tokens]):'+');
    return [id,[r.model,r.operation,r.node,r.revision,range+' '+msg("ток.")].filter(Boolean).join(' · ')];
  });
  const selected=groups.has(select.value)?select.value:labels[0][0];
  const html=options(labels,selected);
  if(select.markup!==html){select.innerHTML=html;select.markup=html}
  select.onchange=()=>{
    const rows=groups.get(select.value);
    const info=labels.find(([id])=>id===select.value)[1];
    body.innerHTML='<small>'+esc(info)+'</small>'+rows.map(({app,stats:s})=>
      '<div class="cacheApp"><strong>'+esc(appLabel(app))+'</strong><dl>'+
      detailRows([[msg("Замеры"),number(s.samples)],[msg("Из кеша"),number(s.cached)+' · '+pct(s.cached/s.input)],
        [msg("Обработано вне кеша"),number(s.uncached)],
        ['TTFT · p50 / p95',s.ttft_samples?elapsed(s.ttft_p50_ms)+' / '+elapsed(s.ttft_p95_ms)+' · '+number(s.ttft_samples):'—']])+
      '</dl></div>').join('')+'<p class="help">'+msg("Только успешные запросы с данными о кеше. Для TTFT указано число замеров.")+
      (data.cache_truncated?' '+msg("Показаны первые 200 строк. Уточните фильтры."):'')+'</p>';
  };
  select.onchange();
}
