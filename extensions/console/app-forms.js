'use strict';

const appTypes={
  'music.generate':{label:msg("Создать музыку"),glyph:'pulse',feature:'durable_jobs'},
  'image.generate':{label:msg("Создать изображение"),glyph:'box',feature:'base64'},
  'audio.diarize':{label:msg("Разделить по говорящим"),glyph:'pulse',profile:'zato.diarization.v1',path:'/v1/audio/diarize'},
  'audio.vad':{label:msg("Найти участки речи"),glyph:'pulse',profile:'zato.vad.v1',path:'/v1/audio/vad'},
  'audio.transcribe':{label:msg("Распознать речь"),glyph:'chat',profile:'openai.transcription.v1'},
  'audio.embed.speaker':{label:msg("Проверить вектор голоса"),glyph:'pulse',profile:'zato.speaker-embeddings.v1',feature:'float'},
  'audio.speak':{label:msg("Озвучить текст"),glyph:'pulse',profile:'openai.speech.v1',feature:'wav'},
  'decision.evaluate':{label:msg("Проверить решение"),glyph:'chart'}
};
const decisionPaths={'typesafe.evaluate.v1':'/v1/systemone','zato.decisions.v1':'/api/v1/decisions',
  'neuraldeep.decisions.v1':'/v1/decisions'};
const decisionLabels=[['choice',msg("Выбор")],['noul',msg("Да или нет")],['score',msg("Шкала")]];
const imageSizes=['256x256','512x512','1024x1024','1024x1536','1536x1024'];
const sizesFor=o=>imageSizes.filter(size=>!o.domains.size||o.domains.size.includes?.(size));
function durationRange(o){
  const range=o.domains.duration;
  return range?[Math.max(1,range.min),Math.min(3600,range.max)]:[1,3600];
}
const privateAudio=o=>!o.external&&o.processing_chain_private;
const canDiarize=o=>privateAudio(o)&&o.features.includes('diarization')&&o.parameters.includes('response_format')&&
  (!o.domains.response_format||o.domains.response_format.includes('diarized_json'));
function isApp(o){
  if(!Object.hasOwn(appTypes,o.operation))return false;
  if((o.operation==='audio.embed.speaker'||appTypes[o.operation].path)&&!privateAudio(o))return false;
  if(o.operation==='music.generate'){
    const [min,max]=durationRange(o);
    if(!o.parameters.includes('duration')||!(min<=max))return false;
  }
  if(o.operation==='image.generate'){
    const {response_format:format,n}=o.domains;
    if(!o.parameters.includes('response_format')||(format&&!format.includes?.('b64_json'))||
      (n&&!(n.min<=1&&n.max>=1))||(o.parameters.includes('size')&&!sizesFor(o).length))return false;
  }
  const {feature,profile}=appTypes[o.operation];
  if(profile||feature)return (!profile||profile===o.profile)&&(!feature||o.features.includes(feature));
  return Object.hasOwn(decisionPaths,o.profile)&&decisionLabels.some(([k])=>o.features.includes(k))&&
    (o.profile!=='zato.decisions.v1'||o.features.includes('native_scores'));
}
function musicSettings(o){
  const [min,max]=durationRange(o),duration=$('duration');
  const value=duration.valueAsNumber;
  duration.min=min;
  duration.max=max;
  if(!(value>=min&&value<=max))duration.value=Math.max(min,Math.min(max,10));
  $('durationRange').hidden=!o.domains.duration;
  $('durationRange').textContent=min===max?msg("Длительность")+" "+min+" "+msg("с"):msg("Длительность от")+" "+min+" "+msg("до")+" "+max+" "+msg("с");
  $('lyricsRow').hidden=$('lyrics').disabled=!o.parameters.includes('lyrics');
}
function imageSettings(o){
  const size=$('imageSize');
  $('imageSizeRow').hidden=size.disabled=!o.parameters.includes('size');
  size.innerHTML=options(sizesFor(o).map(s=>[s,s.replace('x',' × ')]),size.value||'1024x1024');
}
function decisionFields(offers){
  const profiles=[...new Set(offers.map(o=>o.profile))];
  return "<label>"+msg("Профиль")+"<select id=\"decisionProfile\">"+options(profiles.map(p=>[p,p]))+'</select></label>';
}
function decisionQuestion(){
  const type=$('decisionType').value;
  const question={type,instructions:$('question').value.trim()};
  if(!question.instructions)return feedback(msg("Введите вопрос."),$('question'));
  if(type!=='noul'){
    const lines=$('criteria').value.split('\n').map(s=>s.trim()).filter(Boolean);
    const max=type==='choice'?52:10;
    if(lines.length<2||lines.length>max||new Set(lines).size!==lines.length)
      return feedback(msg("Укажите от 2 до {n} разных вариантов. Введите каждый с новой строки.").replace('{n}',max),$('criteria'));
    question.criteria=type==='choice'?Object.fromEntries(lines.map(k=>[k,null])):lines;
  }
  return question;
}
function decisionResult(answer){
  if(answer.type==='noul')return "<div class=\"row\"><strong>"+msg("Вероятность «да»")+"</strong>"+state(pct(answer.noul),'ok')+'</div>';
  const choice=answer.type==='choice';
  const provider=$('decisionProfile').value==='neuraldeep.decisions.v1';
  return '<div class="row"><strong>'+(choice?esc(answer.choice):msg("Оценка")+" "+number(answer.score))+'</strong>'+
    state(msg("Уверенность")+" "+pct(answer.confidence),'ok')+'</div>'+
    Object.entries(answer.probabilities).map(([k,p])=>'<div class="distribution">'+
      '<span>'+esc(choice?k:answer.legend[k])+'</span><meter min="0" max="1" value="'+p+'"></meter>'+
      '<strong>'+pct(p)+'</strong></div>').join('')+
    '<small class="help">'+(provider?msg("Уверенность сообщает модель. Полосы показывают вероятности вариантов."):
      choice?msg("Уверенность учитывает число вариантов. Полосы показывают вероятность каждого."):
      msg("Оценка — средний балл по шкале от 0 до {n}.").replace('{n}',Object.keys(answer.legend).length-1))+'</small>';
}
const audioFormats=['wav','mp3','m4a','mp4','ogg','opus','aac','flac','webm'];
function speechFields(upload){
  return upload?"<fieldset><legend>"+msg("Аудиозапись")+"</legend><div class=\"inset\">"+
      '<div class="detailAction"><button class="secondary" type="button" id="pickAudio">'+icon('file')+
      msg("Выбрать файл")+"</button><code id=\"audioSummary\" aria-live=\"polite\"></code></div>"+
      '<input hidden type="file" id="audioFile" accept=".'+audioFormats.join(',.')+'">'+
      '<small id="audioHint" class="help"></small></div></fieldset>':
      "<label>"+msg("Голос")+"<select id=\"voice\"></select></label>"+
      "<label>"+msg("Текст для озвучки")+"<textarea required rows=\"4\" id=\"prompt\" placeholder=\""+msg("Введите текст")+"\"></textarea>"+
      '<small id="speechHint"></small></label>';
}
function charsHint(n){
  return msg("До {n} символов.").replace('{n}',number(n));
}
function speechSettings(o){
  if(o.operation==='audio.speak')$('speechHint').textContent=
    (o.max_input_chars?charsHint(o.max_input_chars)+' ':'')+msg("Результат можно прослушать и скачать в WAV.");
  const transcribe=o.operation==='audio.transcribe', speaker=o.operation==='audio.embed.speaker';
  if(transcribe||speaker||appTypes[o.operation].path){
    const limit=o.max_input_bytes;
    $('audioHint').textContent=msg("WAV, MP3, M4A и другие форматы · до")+" "+
      (limit<1048576?number(limit/1024)+" "+msg("КиБ"):number(limit/1048576)+" "+msg("МиБ"))+
      (o.max_audio_seconds?" "+msg("· до")+" "+number(o.max_audio_seconds)+" "+msg("с"):'')+msg(". Имя файла не отправляется.");
  }
  if(appTypes[o.operation].path)return;
  if(speaker){
    $('speakerWidth').textContent=number(o.dimensions)+'D';
    return;
  }
  const language=$('audioLanguage');
  const names={ru:msg("Русский"),en:msg("Английский"),Auto:msg("Авто"),Russian:msg("Русский"),English:msg("Английский"),
    German:msg("Немецкий"),French:msg("Французский"),Spanish:msg("Испанский"),Italian:msg("Итальянский"),
    Chinese:msg("Китайский"),Japanese:msg("Японский"),Korean:msg("Корейский"),Portuguese:msg("Португальский")};
  const langs=o.domains.language||(transcribe?['ru','en']:['Auto','Russian','English']);
  const choices=langs.map(k=>[k,names[k]||k]);
  if(transcribe)choices.unshift(['',msg("Авто")]);
  language.innerHTML=options(choices,language.value);
  $('languageRow').hidden=language.disabled=!o.parameters.includes('language');
  if(transcribe){
    $('diarizeRow').hidden=$('diarize').disabled=!canDiarize(o);
    const required=canDiarize(o)&&o.domains.response_format?.length===1;
    $('diarize').checked=required;
    if(required)$('diarize').disabled=true;
  }else{
    const voices=o.domains.voice||['serena'];
    const title=k=>k.split('_').map(s=>s.charAt(0).toUpperCase()+s.slice(1)).join(' ');
    $('voice').innerHTML=options(voices.map(k=>[k,title(k)]),$('voice').value||'serena');
  }
}
function audioUpload(model,offer,diarized){
  const file=$('audioFile').files[0];
  if(!file?.size)return feedback(msg("Выберите непустой аудиофайл."),$('pickAudio'));
  if(file.size>=offer.max_input_bytes)return feedback(msg("Файл слишком большой для выбранного узла."),$('pickAudio'));
  const ext=file.name.split('.').pop().toLowerCase();
  if(!audioFormats.includes(ext))return feedback(msg("Выберите файл в формате")+" "+audioFormats.join(', ')+'.',$('pickAudio'));
  const body=new FormData();
  body.append('model',model);
  if(offer.operation==='audio.embed.speaker')body.append('dimensions',offer.dimensions);
  else if(offer.operation==='audio.transcribe'){
    if(!$('audioLanguage').disabled&&$('audioLanguage').value)body.append('language',$('audioLanguage').value);
    if(diarized){
      body.append('response_format','diarized_json');
      if(offer.parameters.includes('chunking_strategy'))body.append('chunking_strategy','auto');
    }else if(offer.domains.response_format&&!offer.domains.response_format.includes('json')){
      body.append('response_format',offer.domains.response_format[0]);
    }
  }
  body.append('file',file,'audio.'+ext);
  return body;
}
const decimalSeparator=new Intl.NumberFormat(uiLocale).formatToParts(1.1).find(p=>p.type==='decimal').value;
const segmentTime=t=>Math.floor(t/60)+':'+String(Math.floor(t%60)).padStart(2,'0')+
  decimalSeparator+Math.floor(t*10)%10;
function intervalsResult({segments},diarize){
  if(!segments.length)return '<p>'+msg("Речь не обнаружена.")+'</p>';
  const badge=diarize?msg("Говорящих ·")+" "+new Set(segments.map(s=>s.speaker)).size:
    msg("Участков речи ·")+" "+segments.length;
  return state(badge)+'<div class="reply" tabindex="0">'+segments.map((s,i)=>
    '<div class="segment detailAction"><strong>'+esc(diarize?s.speaker:String(i+1))+'</strong>'+
    code(segmentTime(s.start)+' – '+segmentTime(s.end))+'</div>').join('')+'</div>';
}
function transcriptResult(data,diarized){
  if(!diarized||!data.segments.length)return "<strong>"+msg("Расшифровка")+"</strong><div class=\"reply\" tabindex=\"0\">"+
    esc(data.text||msg("Речь не обнаружена."))+'</div>';
  const speakers=new Set(data.segments.map(s=>s.speaker));
  return "<div class=\"detailAction\"><strong>"+msg("Расшифровка")+"</strong>"+state(msg("Говорящих ·")+" "+speakers.size)+'</div>'+
    '<div class="reply" tabindex="0">'+data.segments.map(s=>'<div class="segment"><div class="detailAction">'+
      '<strong>'+esc(s.speaker)+'</strong>'+code(segmentTime(s.start)+' – '+segmentTime(s.end))+'</div>'+esc(s.text)+'</div>').join('')+'</div>';
}
function speakerResult(data){
  const q=data.quality||{};
  const ratio=v=>v>=0&&v<=1?v:null;
  const rows=[
    [msg("Длительность"),data.usage?.audio_seconds,v=>number(v)+" "+msg("с")],
    [msg("Доля речи"),ratio(q.speech_ratio),pct],[msg("Одновременная речь"),ratio(q.overlap_ratio),pct],
    [msg("Доля шума"),ratio(q.noise_ratio),pct],
    [msg("Чистая речь"),q.clean_duration_ms,ms],[msg("Сигнал / шум"),q.snr_db,v=>number(v)+" "+msg("дБ")]
  ];
  return "<div class=\"detailAction\"><strong>"+msg("Вектор голоса")+"</strong>"+state(data.data[0].embedding.length+'D','ok')+'</div>'+
    (q.single_speaker===false?"<small class=\"warn\">"+msg("Не удалось подтвердить, что на записи один говорящий.")+"</small>":'')+
    rows.filter(([,v])=>Number.isFinite(v)).map(([label,v,format])=>'<div class="detailAction">'+esc(label)+
      code(format(v))+'</div>').join('')+
    "<small class=\"help\">"+msg("Размерность и отпечаток совпали. Значения вектора скрыты.")+"</small>";
}
function speechResult(result,blob){
  result.innerHTML="<div class=\"detailAction\"><strong>"+msg("Озвучка")+"</strong><a class=\"ui-button secondary\" download=\"zato.wav\">"+
    icon('file')+msg("Скачать WAV")+"</a></div><audio aria-label=\""+msg("Озвученный текст")+"\" controls preload=\"metadata\"></audio>";
  const audio=result.querySelector('audio');
  audio.src=result.querySelector('a').href=URL.createObjectURL(blob);
}
const jobPattern=/^job_[a-f0-9]{32}$/;
function jobCard(job){
  const [label,tone]=job.result_expired?[msg("Срок хранения истёк"),'warn']:{
    indeterminate:[msg("Нет подтверждения"),'warn'],queued:[msg("В очереди"),''],running:[msg("В работе"),'warn'],
    cancelled:[msg("Отменено"),''],failed:[msg("Ошибка"),'bad'],succeeded:[msg("Готово"),'ok']
  }[job.status];
  const pending=['queued','running'].includes(job.status);
  return "<div class=\"row\"><strong>"+msg("Музыка")+"</strong><span id=\"jobState\" data-status=\""+job.status+'">'+state(label,tone)+'</span></div>'+
    '<code id="jobId">'+esc(job.id)+'</code>'+
    (job.result_expires_at&&!job.result_expired?'<small>'+msg("Скачать до")+' '+esc(new Date(job.result_expires_at*1000).toLocaleString(uiLocale))+'</small>':'')+
    (job.status==='indeterminate'?"<p>"+msg("Приложение не подтвердило приём. Обновите статус без повторной отправки.")+"</p>":'')+
    (job.result_expired?'<p>'+msg("Повтор с тем же ключом не создаст новую запись.")+'</p>':
      '<small class="help">'+msg("Сохраните ID для повторного доступа из карточки модели.")+'</small>')+
    '<div class="detailAction">'+
    (pending||job.status==='indeterminate'?'<button type="submit" class="ui-button secondary" id="jobRefresh">'+icon('reload')+msg("Обновить")+"</button>":'')+
    (pending?"<button type=\"button\" class=\"ui-button secondary bad\" id=\"jobCancel\">"+msg("Отменить задание")+"</button>":'')+
    (job.status==='succeeded'&&!job.result_expired?'<button type="submit" class="ui-button primary" id="jobDownload">'+icon('file')+msg("Скачать аудио")+"</button>":'')+'</div>';
}
function saveAudio(blob,id){
  const extension={'audio/mpeg':'mp3','audio/x-wav':'wav','audio/wav':'wav','audio/ogg':'ogg','audio/flac':'flac','audio/aac':'aac'};
  const link=document.createElement('a');
  link.href=URL.createObjectURL(blob);
  link.download=id+'.'+(extension[blob.type.split(';')[0]]||'audio');
  link.click();
  setTimeout(()=>URL.revokeObjectURL(link.href),30000);
}
function openAppForm(model,operation,key=''){
  const offers=model.offers.filter(o=>o.operation===operation&&isApp(o));
  const {label,glyph,path:intervalPath}=appTypes[operation];
  const music=operation==='music.generate',image=operation==='image.generate',decision=operation==='decision.evaluate';
  const transcribe=operation==='audio.transcribe', speak=operation==='audio.speak';
  const speaker=operation==='audio.embed.speaker', upload=transcribe||speaker||!!intervalPath, speech=upload||speak;
  const base=dataOrigin();
  let current,previous,nonce,lookup=false;
  form(label,glyph,
    '<div class="row appModel">'+code(model.id)+
    (music?"<button class=\"secondary\" type=\"button\" id=\"lookupMode\">"+msg("Найти по ID")+"</button>":'')+'</div>'+
    dataKeyField()+
    (music?"<label id=\"lookupRow\" hidden>"+msg("ID задания")+"<input id=\"jobLookup\" spellcheck=\"false\" placeholder=\"job_…\" maxlength=\"36\"></label>":'')+
    '<fieldset class="formGroup" id="appInput">'+
    (decision?decisionFields(offers):'')+
    "<div class=\"fields\"><label>"+msg("Узел")+"<select id=\"deployment\"></select></label>"+
    (intervalPath?'':speaker?"<label>"+msg("Размерность")+"<output id=\"speakerWidth\"></output></label>":
      speech?"<label id=\"languageRow\">"+msg("Язык")+"<select id=\"audioLanguage\"></select></label>":
      music?stepper('duration',msg("Длительность, с"),30,3600):
      decision?"<label>"+msg("Тип ответа")+"<select id=\"decisionType\"></select></label>":
      "<label id=\"imageSizeRow\">"+msg("Размер, пикс.")+"<select id=\"imageSize\"></select></label>")+'</div>'+
    (music?'<small id="durationRange" class="help" hidden></small>':'')+
    (transcribe?'<label class="switchRow" id="diarizeRow" hidden><input type="checkbox" role="switch" id="diarize">'+
      "<span>"+msg("Разделить по говорящим")+"<small>"+msg("Реплики с метками времени. Только частная обработка.")+"</small></span></label>":'')+
    (speaker?"<small class=\"help\">"+msg("Только частная обработка. Выберите короткую запись одного говорящего, желательно WAV 16 кГц.")+"</small>":'')+
    (speech?speechFields(upload):
      '<label>'+(decision?msg("Контекст"):msg("Описание"))+'<textarea id="prompt" required rows="3" placeholder="'+
      (music?msg("Жанр, настроение, инструменты"):decision?msg("Текст, который нужно оценить"):msg("Сюжет, композиция, стиль"))+'"></textarea></label>')+
    (music?"<label id=\"lyricsRow\">"+msg("Текст песни")+"<textarea id=\"lyrics\" rows=\"3\" placeholder=\""+msg("Необязательно")+"\"></textarea></label>":'')+
    (decision?"<label>"+msg("Вопрос")+"<input id=\"question\" required placeholder=\""+msg("Какой отдел обработает обращение?")+"\"></label>"+
      '<label id="criteriaRow"><span id="criteriaTitle"></span><textarea rows="3" id="criteria"></textarea>'+
      "<small>"+msg("Каждый вариант с новой строки.")+"</small></label>":'')+'</fieldset>'+
    '<label id="outsideRow" class="switchRow" hidden><input type="checkbox" role="switch" id="sendOutside">'+
      "<span>"+msg("Внешняя обработка")+"<small id=\"destination\"></small></span></label>"+
    '<section class="inset" aria-live="polite" id="appResult" hidden></section>',
    intervalPath?label:transcribe?msg("Распознать"):speak?msg("Озвучить"):decision||speaker?msg("Проверить"):msg("Создать"),submit);
  setupDataKey(key);
  $('cancel').insertAdjacentHTML('beforebegin',"<button type=\"button\" class=\"ui-button secondary\" id=\"abortChat\" hidden>"+msg("Не ждать")+"</button>");
  const stop=$('abortChat');
  const input=$('appInput'),result=$('appResult'),node=$('deployment'),outside=$('sendOutside');
  const offer=()=>offers.find(o=>o.node===node.value&&(!decision||o.profile===$('decisionProfile').value));
  function criteria(){
    const kind=$('decisionType').value;
    $('criteriaRow').hidden=kind==='noul';
    $('criteriaTitle').textContent=kind==='score'?msg("Шкала от низкого к высокому"):msg("Варианты ответа");
    $('criteria').placeholder=kind==='score'?msg("Может подождать")+"\n"+msg("Сегодня")+"\n"+msg("Срочно"):msg("Поддержка")+"\n"+msg("Оплата")+"\n"+msg("Безопасность");
  }
  function destination(){
    const o=offer();
    outside.checked=false;
    $('outsideRow').hidden=lookup?!offers.some(o=>o.external):!o.external;
    if(music)musicSettings(o);
    if(image)imageSettings(o);
    const sent=music?($('lyrics').disabled?msg("описание и длительность"):msg("описание, длительность и указанный текст песни")):
      image?msg("описание и параметры изображения"):transcribe?msg("аудиозапись"):speak?msg("текст"):msg("содержимое запроса");
    $('destination').textContent=lookup?msg("Разрешить обращение к внешнему владельцу задания с передачей IP."):
      msg("Провайдер")+" "+o.provider+" "+msg("получит")+" "+sent+" "+msg("и IP клиента.")+
      (music||image?" "+msg("Генерация может быть платной."):'');
    if(speech)speechSettings(o);
    if(decision){
      $('decisionType').innerHTML=options(decisionLabels.filter(([k])=>offer().features.includes(k)),$('decisionType').value);
      criteria();
    }
  }
  function deployments(){
    const nodes=new Set(offers.filter(o=>!decision||o.profile===$('decisionProfile').value).map(o=>o.node));
    node.innerHTML=options([...nodes].map(id=>[id,nodeLabel(id)]),node.value);
    destination();
  }
  deployments();
  node.onchange=destination;
  if(upload){
    $('pickAudio').onclick=()=>$('audioFile').click();
    $('audioFile').onchange=e=>{
      outside.checked=false;
      const file=e.target.files[0];
      $('pickAudio').removeAttribute('aria-invalid');
      $('audioSummary').textContent=file?number(Math.ceil(file.size/1024))+" "+msg("КиБ"):'';
    };
  }
  if(decision){
    $('decisionProfile').onchange=deployments;
    $('decisionType').onchange=criteria;
  }
  if(music)$('lookupMode').onclick=()=>{
    lookup=!lookup;
    input.hidden=input.disabled=lookup;
    $('lookupRow').hidden=!lookup;
    $('lookupMode').textContent=lookup?msg("Новое задание"):msg("Найти по ID");
    $('submit').textContent=lookup?msg("Найти"):msg("Создать");
    feedback('');
    destination();
    $(lookup?'jobLookup':'prompt').focus();
  };
  function releaseAudio(){
    const audio=result.querySelector('audio');
    if(!audio)return;
    audio.pause();
    URL.revokeObjectURL(audio.src);
    result.replaceChildren();
  }
  if(speak)$('panel').addEventListener('close',releaseAudio,{once:true});
  $('edit').addEventListener('input',e=>{
    if((music||image)&&e.target!==outside)outside.checked=false;
    if(!current)result.hidden=true;
    if(speak)releaseAudio();
  });
  async function submit(button){
    const token=secretFrom($('dataKey').value);
    if(!/^zk_[0-9a-f]{32}\.[0-9a-f]{64}$/.test(token))
      return feedback(msg("Укажите ключ клиента с префиксом zk_."),$('dataKey'));
    if(speak&&offer().max_input_chars&&Array.from($('prompt').value).length>offer().max_input_chars)
      return feedback(charsHint(offer().max_input_chars),$('prompt'));
    if(!lookup&&offer().external&&!outside.checked)
      return feedback(msg("Подтвердите внешнюю обработку."),outside);
    const headers={'X-Zato-App':'zato-console',Authorization:'Bearer '+token};
    const diarized=transcribe&&$('diarize').checked;
    if(!outside.checked||speaker||diarized)headers['X-Zato-Policy']='private-only';
    let body,path;
    if(current||lookup){
      const id=current?.id||$('jobLookup').value.trim();
      if(!jobPattern.test(id))return feedback(msg("Проверьте ID задания."),$('jobLookup'));
      path='/api/v1/jobs/'+id;
      if(button?.id==='confirmCancel'){
        path+='/cancel';
        body='{}';
      }else if(button?.id==='jobDownload')path+='/result';
    }else if(upload){
      body=audioUpload(model.id,offer(),diarized);
      if(!body)return;
      path=intervalPath||(speaker?'/api/v1/audio/embeddings':'/v1/audio/transcriptions');
      if(speaker)headers['X-Zato-Output-Fingerprint']=model.output_fingerprint;
      headers['X-Zato-Deployment']=node.value;
      result.hidden=true;
    }else{
      const prompt=$('prompt').value;
      if(!prompt.trim())return feedback(msg("Заполните поле."),$('prompt'));
      headers['X-Zato-Deployment']=node.value;
      const data={model:model.id};
      if(speak){
        path='/v1/audio/speech';
        Object.assign(data,{input:prompt,voice:$('voice').value,response_format:'wav'});
        if(!$('audioLanguage').disabled)data.language=$('audioLanguage').value;
        releaseAudio();
        result.hidden=true;
      }else if(decision){
        const answer=decisionQuestion();
        if(!answer)return;
        path=decisionPaths[$('decisionProfile').value];
        headers['X-Zato-Output-Fingerprint']=model.output_fingerprint;
        Object.assign(data,{state:prompt,questions:{answer}});
      }else if(music){
        path='/api/v1/music/generations';
        Object.assign(data,{prompt,duration:$('duration').valueAsNumber});
        if(!$('lyrics').disabled&&$('lyrics').value.trim())data.lyrics=$('lyrics').value;
        const signature=JSON.stringify([data,node.value,outside.checked]);
        if(previous!==signature)nonce=crypto.randomUUID();
        previous=signature;
        headers['Idempotency-Key']=nonce;
      }else{
        path='/v1/images/generations';
        Object.assign(data,{prompt,response_format:'b64_json'});
        if(!$('imageSize').disabled)data.size=$('imageSize').value;
        if(offer().domains.n)data.n=1;
      }
      body=JSON.stringify(data);
    }
    if(typeof body==='string')headers['Content-Type']='application/json';
    const controller=new AbortController();
    stop.hidden=false;
    stop.onclick=()=>controller.abort();
    try{
      const response=await fetch(base+path,{method:body?'POST':'GET',headers,body,credentials:'omit',
        cache:'no-store',redirect:'error',signal:controller.signal});
      if(!result.isConnected)return;
      const pending=music&&response.status===503&&response.headers.get('Location')?.match(/^\/api\/v1\/jobs\/(job_[0-9a-f]{32})$/);
      if(response.status===410&&button?.id==='jobDownload'){
        current.result_expired=true;
        result.innerHTML=jobCard(current);
        return;
      }
      if(!response.ok&&!pending)return feedback(({
        400:msg("Проверьте параметры запроса."),401:msg("Проверьте ключ и срок действия."),403:msg("Ключ не даёт доступа к операции."),
        404:msg("Модель или задание недоступны для этого ключа."),409:msg("Проверьте статус задания и параметры запроса."),
        413:msg("Слишком большой запрос для выбранного узла."),429:msg("Слишком много запросов. Повторите позже."),
        502:msg("Приложение вернуло некорректный ответ.")
      })[response.status]||msg("Узел недоступен. Повторите позже."));
      if(button?.id==='jobDownload')return saveAudio(await response.blob(),current.id);
      const data=pending?{id:pending[1],status:'indeterminate'}:speak?await response.blob():await response.json();
      if(!result.isConnected)return;
      if(music){
        if(!jobPattern.test(data.id))return feedback(msg("Не удалось получить ID задания."));
        current=data;
        $('destination').textContent=msg("Разрешить обращение к внешнему владельцу задания с передачей IP.");
        if(data.model)$('edit').querySelector('.appModel code').textContent=data.model;
        $('panelTitle').textContent=msg("Музыкальное задание");
        result.innerHTML=jobCard(data);
        input.hidden=$('lookupMode').hidden=$('submit').hidden=$('lookupRow').hidden=true;
        input.disabled=true;
        $('cancel').textContent=msg("Готово");
        if($('jobCancel'))$('jobCancel').onclick=()=>{
          $('jobCancel').outerHTML="<button type=\"submit\" id=\"confirmCancel\" class=\"ui-button danger\">"+msg("Подтвердить отмену")+"</button>";
        };
      }else if(speak){
        if(!data.size||!['audio/wav','audio/x-wav'].includes(data.type.split(';')[0]))
          return feedback(msg("Приложение не вернуло WAV."));
        speechResult(result,data);
      }else if(intervalPath){
        result.innerHTML=intervalsResult(data,operation==='audio.diarize');
      }else if(transcribe){
        result.innerHTML=transcriptResult(data,diarized);
      }else if(speaker){
        if(response.headers.get('X-Zato-Output-Fingerprint')!==model.output_fingerprint||
          data.output_fingerprint!==model.output_fingerprint||data.data[0].embedding.length!==offer().dimensions)
          return feedback(msg("Размерность или отпечаток вектора не совпадают."));
        result.innerHTML=speakerResult(data);
      }else if(decision){
        if(response.headers.get('X-Zato-Output-Fingerprint')!==model.output_fingerprint)
          return feedback(msg("Не совпадает отпечаток модели."));
        result.innerHTML=(data.usage?.state_truncated?"<p class=\"warn\">"+msg("Модель обработала только часть контекста.")+"</p>":'')+
          decisionResult(data.answers.answer);
      }else{
        const img=new Image();
        img.alt=msg("Созданное изображение");
        img.onerror=()=>{if(img.isConnected)feedback(msg("Не удалось открыть PNG."))};
        img.src='data:image/png;base64,'+data.data[0].b64_json;
        const link=document.createElement('a');
        link.href=img.src;
        link.download='zato.png';
        link.textContent=msg("Скачать PNG");
        result.replaceChildren(img,link);
      }
      result.hidden=false;
      result.scrollIntoView({block:upload?'center':'nearest'});
      refresh(true);
    }catch{
      if(result.isConnected)feedback(music&&!current&&!lookup?
        msg("Нет подтверждения. Повторите в этой форме с теми же параметрами, чтобы избежать дубля."):
        controller.signal.aborted?msg("Ожидание остановлено. Приложение может продолжать работу."):
        msg("Связь со шлюзом прервалась. Проверьте соединение."));
    }finally{
      stop.hidden=true;
      stop.onclick=null;
    }
  }
  $(key?(upload?'pickAudio':'prompt'):'dataKey').focus();
}
