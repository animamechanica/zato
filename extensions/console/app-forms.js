'use strict';

const appTypes={
  'music.generate':{label:'Создать музыку',glyph:'pulse',feature:'durable_jobs'},
  'image.generate':{label:'Создать изображение',glyph:'box',feature:'base64'},
  'audio.transcribe':{label:'Распознать речь',glyph:'chat',profile:'openai.transcription.v1'},
  'audio.speak':{label:'Озвучить текст',glyph:'pulse',profile:'openai.speech.v1',feature:'wav'},
  'decision.evaluate':{label:'Проверить решение',glyph:'chart'}
};
const decisionPaths={'typesafe.evaluate.v1':'/v1/systemone','zato.decisions.v1':'/api/v1/decisions',
  'neuraldeep.decisions.v1':'/v1/decisions'};
const decisionLabels=[['choice','Выбор'],['noul','Да или нет'],['score','Шкала']];
function isApp(o){
  if(!Object.hasOwn(appTypes,o.operation))return false;
  const {feature,profile}=appTypes[o.operation];
  if(profile||feature)return (!profile||profile===o.profile)&&(!feature||o.features.includes(feature));
  return Object.hasOwn(decisionPaths,o.profile)&&decisionLabels.some(([k])=>o.features.includes(k))&&
    (o.profile!=='zato.decisions.v1'||o.features.includes('native_scores'));
}
function decisionFields(offers){
  const profiles=[...new Set(offers.map(o=>o.profile))];
  return '<label>Профиль<select id="decisionProfile">'+options(profiles.map(p=>[p,p]))+'</select></label>';
}
function decisionQuestion(){
  const type=$('decisionType').value;
  const question={type,instructions:$('question').value.trim()};
  if(!question.instructions)return feedback('Введите вопрос.',$('question'));
  if(type!=='noul'){
    const lines=$('criteria').value.split('\n').map(s=>s.trim()).filter(Boolean);
    const max=type==='choice'?52:10;
    if(lines.length<2||lines.length>max||new Set(lines).size!==lines.length)
      return feedback('Укажите от 2 до '+max+' разных вариантов. Введите каждый с новой строки.',$('criteria'));
    question.criteria=type==='choice'?Object.fromEntries(lines.map(k=>[k,null])):lines;
  }
  return question;
}
function decisionResult(answer){
  if(answer.type==='noul')return '<div class="row"><strong>Вероятность «да»</strong>'+state(pct(answer.noul),'ok')+'</div>';
  const choice=answer.type==='choice';
  const provider=$('decisionProfile').value==='neuraldeep.decisions.v1';
  return '<div class="row"><strong>'+(choice?esc(answer.choice):'Оценка '+number(answer.score))+'</strong>'+
    state('Уверенность '+pct(answer.confidence),'ok')+'</div>'+
    Object.entries(answer.probabilities).map(([k,p])=>'<div class="distribution">'+
      '<span>'+esc(choice?k:answer.legend[k])+'</span><meter min="0" max="1" value="'+p+'"></meter>'+
      '<strong>'+pct(p)+'</strong></div>').join('')+
    '<small class="help">'+(provider?'Уверенность сообщает модель. Полосы показывают вероятности вариантов.':
      choice?'Уверенность учитывает число вариантов. Полосы показывают вероятность каждого.':
      'Оценка — средний балл по шкале от 0 до '+(Object.keys(answer.legend).length-1)+'.')+'</small>';
}
const audioFormats=['wav','mp3','m4a','mp4','ogg','opus','aac','flac','webm'];
function speechFields(transcribe){
  return transcribe?'<fieldset><legend>Аудиозапись</legend><div class="inset">'+
      '<div class="detailAction"><button class="secondary" type="button" id="pickAudio">'+icon('file')+
      'Выбрать файл</button><code id="audioSummary" aria-live="polite"></code></div>'+
      '<input hidden type="file" id="audioFile" accept=".'+audioFormats.join(',.')+'">'+
      '<small id="audioHint" class="help"></small></div></fieldset>':
      '<label>Голос<select id="voice"></select></label>'+
      '<label>Текст для озвучки<textarea required rows="4" id="prompt" maxlength="5000" placeholder="Введите текст"></textarea>'+
      '<small>До 5 000 символов. Результат можно прослушать и скачать в WAV.</small></label>';
}
function speechSettings(o,transcribe){
  const language=$('audioLanguage');
  const names={ru:'Русский',en:'Английский',Auto:'Авто',Russian:'Русский',English:'Английский',
    German:'Немецкий',French:'Французский',Spanish:'Испанский',Italian:'Итальянский',
    Chinese:'Китайский',Japanese:'Японский',Korean:'Корейский',Portuguese:'Португальский'};
  const langs=o.domains.language||(transcribe?['ru','en']:['Auto','Russian','English']);
  const choices=langs.map(k=>[k,names[k]||k]);
  if(transcribe)choices.unshift(['','Авто']);
  language.innerHTML=options(choices,language.value);
  $('languageRow').hidden=language.disabled=!o.parameters.includes('language');
  if(transcribe){
    $('audioHint').textContent='WAV, MP3, M4A и другие форматы · до '+number(o.max_input_bytes/1048576)+' МиБ. Имя файла не отправляется.';
  }else{
    const voices=o.domains.voice||['serena'];
    const title=k=>k.split('_').map(s=>s.charAt(0).toUpperCase()+s.slice(1)).join(' ');
    $('voice').innerHTML=options(voices.map(k=>[k,title(k)]),$('voice').value||'serena');
  }
}
function audioUpload(model,offer){
  const file=$('audioFile').files[0];
  if(!file?.size)return feedback('Выберите непустой аудиофайл.',$('pickAudio'));
  if(file.size>=offer.max_input_bytes)return feedback('Файл слишком большой для выбранного узла.',$('pickAudio'));
  const ext=file.name.split('.').pop().toLowerCase();
  if(!audioFormats.includes(ext))return feedback('Выберите файл в формате '+audioFormats.join(', ')+'.',$('pickAudio'));
  const body=new FormData();
  body.append('model',model);
  if(!$('audioLanguage').disabled&&$('audioLanguage').value)body.append('language',$('audioLanguage').value);
  body.append('file',file,'audio.'+ext);
  return body;
}
function speechResult(result,blob){
  result.innerHTML='<div class="detailAction"><strong>Озвучка</strong><a class="ui-button secondary" download="zato.wav">'+
    icon('file')+'Скачать WAV</a></div><audio aria-label="Озвученный текст" controls preload="metadata"></audio>';
  const audio=result.querySelector('audio');
  audio.src=result.querySelector('a').href=URL.createObjectURL(blob);
}
const jobPattern=/^job_[a-f0-9]{32}$/;
function jobCard(job){
  const [label,tone]={
    indeterminate:['Нет подтверждения','warn'],queued:['В очереди',''],running:['В работе','warn'],
    cancelled:['Отменено',''],failed:['Ошибка','bad'],succeeded:['Готово','ok']
  }[job.status];
  const pending=['queued','running'].includes(job.status);
  return '<div class="row"><strong>Музыка</strong><span id="jobState" data-status="'+job.status+'">'+state(label,tone)+'</span></div>'+
    '<code id="jobId">'+esc(job.id)+'</code>'+
    (job.status==='indeterminate'?'<p>Приложение не подтвердило приём. Обновите статус без повторной отправки.</p>':'')+
    '<small class="help">Сохраните ID для повторного доступа из карточки модели.</small>'+
    '<div class="detailAction">'+
    (pending||job.status==='indeterminate'?'<button type="submit" class="ui-button secondary" id="jobRefresh">'+icon('reload')+'Обновить</button>':'')+
    (pending?'<button type="button" class="ui-button secondary bad" id="jobCancel">Отменить задание</button>':'')+
    (job.status==='succeeded'?'<button type="submit" class="ui-button primary" id="jobDownload">'+icon('file')+'Скачать аудио</button>':'')+'</div>';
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
  const {label,glyph}=appTypes[operation];
  const music=operation==='music.generate', decision=operation==='decision.evaluate';
  const transcribe=operation==='audio.transcribe', speak=operation==='audio.speak';
  const speech=transcribe||speak;
  const base='http://127.0.0.1:'+Number(snapshot.data_port);
  let current,previous,nonce,lookup=false;
  form(label,glyph,
    '<div class="row appModel">'+code(model.id)+
    (music?'<button class="secondary" type="button" id="lookupMode">Найти по ID</button>':'')+'</div>'+
    dataKeyField()+
    (music?'<label id="lookupRow" hidden>ID задания<input id="jobLookup" spellcheck="false" placeholder="job_…" maxlength="36"></label>':'')+
    '<fieldset class="formGroup" id="appInput">'+
    (decision?decisionFields(offers):'')+
    '<div class="fields"><label>Узел<select id="deployment"></select></label>'+
    (speech?'<label id="languageRow">Язык<select id="audioLanguage"></select></label>':
      music?stepper('duration','Длительность, с',30,3600):
      decision?'<label>Тип ответа<select id="decisionType"></select></label>':
      '<label>Размер, пикс.<select id="imageSize">'+options(['256x256','512x512','1024x1024','1024x1536','1536x1024']
        .map(size=>[size,size.replace('x',' × ')]),'1024x1024')+'</select></label>')+'</div>'+
    (speech?speechFields(transcribe):
      '<label>'+(decision?'Контекст':'Описание')+'<textarea id="prompt" required rows="3" placeholder="'+
      (music?'Жанр, настроение, инструменты':decision?'Текст, который нужно оценить':'Сюжет, композиция, стиль')+'"></textarea></label>')+
    (music?'<label>Текст песни<textarea id="lyrics" rows="3" placeholder="Необязательно"></textarea></label>':'')+
    (decision?'<label>Вопрос<input id="question" required placeholder="Какой отдел обработает обращение?"></label>'+
      '<label id="criteriaRow"><span id="criteriaTitle"></span><textarea rows="3" id="criteria"></textarea>'+
      '<small>Каждый вариант с новой строки.</small></label>':'')+'</fieldset>'+
    '<label id="outsideRow" class="switchRow" hidden><input type="checkbox" role="switch" id="sendOutside">'+
      '<span>Внешняя обработка<small id="destination"></small></span></label>'+
    '<section class="inset" aria-live="polite" id="appResult" hidden></section>',
    transcribe?'Распознать':speak?'Озвучить':decision?'Проверить':'Создать',submit);
  setupDataKey(key);
  $('cancel').insertAdjacentHTML('beforebegin','<button type="button" class="ui-button secondary" id="abortChat" hidden>Не ждать</button>');
  const stop=$('abortChat');
  const input=$('appInput'),result=$('appResult'),node=$('deployment'),outside=$('sendOutside');
  const offer=()=>offers.find(o=>o.node===node.value&&(!decision||o.profile===$('decisionProfile').value));
  function criteria(){
    const kind=$('decisionType').value;
    $('criteriaRow').hidden=kind==='noul';
    $('criteriaTitle').textContent=kind==='score'?'Шкала от низкого к высокому':'Варианты ответа';
    $('criteria').placeholder=kind==='score'?'Может подождать\nСегодня\nСрочно':'Поддержка\nОплата\nБезопасность';
  }
  function destination(){
    outside.checked=false;
    $('outsideRow').hidden=lookup?!offers.some(o=>o.external):!offer().external;
    $('destination').textContent=lookup?'Разрешить обращение к внешнему владельцу задания с передачей IP.':
      'Узел '+nodeLabel(node.value)+' получит '+(transcribe?'аудиозапись':speak?'текст':'содержимое запроса')+' и ваш IP.';
    if(speech)speechSettings(offer(),transcribe);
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
  if(transcribe){
    $('pickAudio').onclick=()=>$('audioFile').click();
    $('audioFile').onchange=e=>{
      outside.checked=false;
      const file=e.target.files[0];
      $('pickAudio').removeAttribute('aria-invalid');
      $('audioSummary').textContent=file?number(Math.ceil(file.size/1024))+' КиБ':'';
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
    $('lookupMode').textContent=lookup?'Новое задание':'Найти по ID';
    $('submit').textContent=lookup?'Найти':'Создать';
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
  if(speak)$('modal').addEventListener('close',releaseAudio,{once:true});
  $('edit').addEventListener('input',()=>{
    if(!current)result.hidden=true;
    if(speak)releaseAudio();
  });
  async function submit(button){
    const token=secretFrom($('dataKey').value);
    if(!/^zk_[0-9a-f]{32}\.[0-9a-f]{64}$/.test(token))
      return feedback('Укажите ключ клиента с префиксом zk_.',$('dataKey'));
    if(!lookup&&offer().external&&!outside.checked)
      return feedback('Подтвердите внешнюю обработку.',outside);
    const headers={Authorization:'Bearer '+token};
    if(!outside.checked)headers['X-Zato-Policy']='private-only';
    let body,path;
    if(current||lookup){
      const id=current?.id||$('jobLookup').value.trim();
      if(!jobPattern.test(id))return feedback('Проверьте ID задания.',$('jobLookup'));
      path='/api/v1/jobs/'+id;
      if(button?.id==='confirmCancel'){
        path+='/cancel';
        body='{}';
      }else if(button?.id==='jobDownload')path+='/result';
    }else if(transcribe){
      body=audioUpload(model.id,offer());
      if(!body)return;
      path='/v1/audio/transcriptions';
      headers['X-Zato-Deployment']=node.value;
    }else{
      const prompt=$('prompt').value;
      if(!prompt.trim())return feedback('Заполните поле.',$('prompt'));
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
        if($('lyrics').value.trim())data.lyrics=$('lyrics').value;
        const signature=JSON.stringify([data,node.value,outside.checked]);
        if(previous!==signature)nonce=crypto.randomUUID();
        previous=signature;
        headers['Idempotency-Key']=nonce;
      }else{
        path='/v1/images/generations';
        Object.assign(data,{prompt,size:$('imageSize').value,response_format:'b64_json'});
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
      if(!response.ok&&!pending)return feedback(({
        400:'Проверьте параметры запроса.',401:'Проверьте ключ и срок действия.',403:'Ключ не даёт доступа к операции.',
        404:'Модель или задание недоступны для этого ключа.',409:'Проверьте статус задания и параметры запроса.',
        413:'Слишком большой запрос для выбранного узла.',429:'Слишком много запросов. Повторите позже.',
        502:'Приложение вернуло некорректный ответ.'
      })[response.status]||'Узел недоступен. Повторите позже.');
      if(button?.id==='jobDownload')return saveAudio(await response.blob(),current.id);
      const data=pending?{id:pending[1],status:'indeterminate'}:speak?await response.blob():await response.json();
      if(!result.isConnected)return;
      if(music){
        if(!jobPattern.test(data.id))return feedback('Не удалось получить ID задания.');
        current=data;
        if(data.model)$('edit').querySelector('.appModel code').textContent=data.model;
        $('modalTitle').textContent='Музыкальное задание';
        result.innerHTML=jobCard(data);
        input.hidden=$('lookupMode').hidden=$('submit').hidden=$('lookupRow').hidden=true;
        input.disabled=true;
        $('cancel').textContent='Готово';
        if($('jobCancel'))$('jobCancel').onclick=()=>{
          $('jobCancel').outerHTML='<button type="submit" id="confirmCancel" class="ui-button danger">Подтвердить отмену</button>';
        };
      }else if(speak){
        if(!data.size||!['audio/wav','audio/x-wav'].includes(data.type.split(';')[0]))
          return feedback('Приложение не вернуло WAV.');
        speechResult(result,data);
      }else if(transcribe){
        result.innerHTML='<strong>Расшифровка</strong><div class="reply" tabindex="0">'+esc(data.text||'Речь не обнаружена.')+'</div>';
      }else if(decision){
        if(response.headers.get('X-Zato-Output-Fingerprint')!==model.output_fingerprint)
          return feedback('Не совпадает отпечаток модели.');
        result.innerHTML=(data.usage?.state_truncated?'<p class="warn">Модель обработала только часть контекста.</p>':'')+
          decisionResult(data.answers.answer);
      }else{
        const img=new Image();
        img.alt='Созданное изображение';
        img.onerror=()=>{if(img.isConnected)feedback('Не удалось открыть PNG.')};
        img.src='data:image/png;base64,'+data.data[0].b64_json;
        const link=document.createElement('a');
        link.href=img.src;
        link.download='zato.png';
        link.textContent='Скачать PNG';
        result.replaceChildren(img,link);
      }
      result.hidden=false;
      result.scrollIntoView({block:'nearest'});
      refresh(true);
    }catch{
      if(result.isConnected)feedback(music&&!current&&!lookup?
        'Нет подтверждения. Повторите в этой форме с теми же параметрами, чтобы избежать дубля.':
        controller.signal.aborted?'Ожидание остановлено. Приложение может продолжать работу.':
        'Связь со шлюзом прервалась. Проверьте соединение.');
    }finally{
      stop.hidden=true;
      stop.onclick=null;
    }
  }
  $(key?(transcribe?'pickAudio':'prompt'):'dataKey').focus();
}
