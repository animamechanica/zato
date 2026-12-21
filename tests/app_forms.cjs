const playwright=require('playwright');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const {op,admin,data,digest:{key},browser:engine}=JSON.parse(fs.readFileSync(0,'utf-8'));

async function run(page){
  page.setDefaultTimeout(10000);
  const errors=[];
  page.on('pageerror',()=>errors.push('page error'));

  page.on('request',req=>{
    const url=new URL(req.url());
    if(!['http:','https:'].includes(url.protocol))return;
    if(![admin,data].includes(url.origin)||[key,op].some(t=>url.href.includes(t)))errors.push('unexpected URL');
    const auth=req.headers().authorization;
    if(auth&&auth!=='Bearer '+(url.origin===admin?op:key))errors.push('wrong bearer');
    if(['/v1/images/generations','/api/v1/music/generations'].includes(url.pathname)&&req.method()==='POST'){
      const local=req.headers()['x-zato-deployment']==='a-01';
      if(local!==(req.headers()['x-zato-policy']==='private-only'))errors.push('wrong media policy');
    }
    if(url.pathname.includes('/v1/audio/')&&req.method()==='POST'){
      const speaker=url.pathname==='/api/v1/audio/embeddings';
      const local=speaker||req.headers()['x-zato-deployment']==='a-01';
      if(req.headers()['x-zato-deployment']!==(local?'a-01':'b-01'))errors.push('wrong speech deployment');
      if(local&&req.headers()['x-zato-policy']!=='private-only')errors.push('missing private policy');
      if(speaker&&req.headers()['x-zato-output-fingerprint']!=='test-speaker-256-v1')errors.push('missing fingerprint');
      if(req.postDataBuffer()?.includes('private-upload'))errors.push('exposed audio filename');
    }
  });
  const shown=selector=>page.locator(selector).waitFor();
  const click=id=>page.locator('#'+id).click();
  const storage=async()=>{
    assert(await page.evaluate(token=>localStorage.length===0&&sessionStorage.length===1&&
      sessionStorage.getItem('zato.operator')===token,op),'unexpected browser storage');
  };
  const layout=async name=>{
    await storage();
    await page.evaluate(()=>document.fonts.ready);
    for(const width of [1366,390]){
      await page.setViewportSize({width,height:844});
      await page.emulateMedia({reducedMotion:width===390?'reduce':'no-preference'});
      assert(await page.evaluate(tokens=>{
        const modal=document.getElementById('panel');
        return document.documentElement.scrollWidth<=innerWidth&&modal.scrollWidth<=modal.clientWidth&&
          !tokens.some(t=>document.body.innerText.includes(t));
      },[op,key]),'overflow or exposed key in '+name+' '+width);
      if(process.env.ZATO_SHOTS==='-'){
        if(name==='speaker')await page.locator('#appResult').evaluate(el=>el.scrollIntoView({block:'center'}));
        const shot=await page.screenshot({animations:'disabled',mask:[page.locator('#dataKey')]});
        console.log('PNG',name+'-'+width,shot.toString('base64'));
      }
    }
  };
  const open=async model=>{
    await page.locator('tr[data-section=models]:has-text("demo/'+model+'@r1")').click();
    await click('manage');
    await shown('#dataKey[type=password]');
    assert(!await page.inputValue('#dataKey'),'data key reused after closing');
    await page.fill('#dataKey',key);
    await storage();
  };
  const close=async()=>{
    await page.keyboard.press('Escape');
    await page.locator('#panel').waitFor({state:'hidden'});
    await storage();
  };
  await page.goto(admin);
  await page.fill('#token',op);
  await page.click('#login .primary');
  await page.click('nav a[href="#keys"]');
  await click('action');
  await page.fill('#tenant','ui-media');
  await page.uncheck('[name=models][value="demo/chat@r1"]');
  assert(!await page.isChecked('[name=operations][value="llm.chat"]'));
  for(const name of ['image','music']){
    await page.check('[name=models][value="demo/'+name+'@r1"]');
    await page.check('[name=operations][value="'+name+'.generate"]');
  }
  await click('submit');
  await shown('#secret');
  await click('tryKey');
  await shown('#duration');
  assert.equal(await page.locator('#deployment option').count(),1);
  assert.equal(await page.inputValue('#deployment'),'a-01');
  assert(!await page.locator('#outsideRow').isVisible());
  await close();
  await page.click('nav a[href="#models"]');

  const music=async(status)=>{
    await open('music');
    assert.equal(await page.inputValue('#duration'),'30');
    assert(!await page.locator('#outsideRow').isVisible());
    await page.fill('#prompt','browser-melody');
    await page.fill('#duration','30');
    await page.fill('#lyrics','browser-lyrics');
    await click('submit');
    await shown('#jobState[data-status='+status+']');
    const id=(await page.innerText('#appResult #jobId')).trim();
    assert(/^job_[a-f0-9]{32}$/.test(id),'expected public job ID');
    return id;
  };
  const first=await music('queued');
  await layout('music');
  await close();
  await open('music');
  await click('lookupMode');
  await page.fill('#jobLookup',first);
  await click('submit');
  await shown('#jobState[data-status=running]');
  await click('jobCancel');
  await click('confirmCancel');
  await shown('#jobState[data-status=cancelled]');
  assert(!await page.locator('#jobDownload').isVisible());
  await close();
  assert(await music('indeterminate')!==first,'separate submissions need distinct jobs');
  await click('jobRefresh');
  await shown('#jobState[data-status=queued]');
  await click('jobRefresh');
  await shown('#jobState[data-status=succeeded]');
  const [file]=await Promise.all([page.waitForEvent('download'),click('jobDownload')]);
  const wav=fs.readFileSync(await file.path());
  assert(wav.length===4140&&wav.toString('ascii',0,4)==='RIFF'&&wav.toString('ascii',8,12)==='WAVE');
  await click('jobDownload');
  await page.getByText('Срок хранения истёк').waitFor();
  assert.equal(await page.locator('#jobDownload').count(),0);
  await layout('expired');
  await close();

  await open('music');
  await page.fill('#prompt','browser-short');
  await page.fill('#lyrics','browser-hidden-lyrics');
  await page.selectOption('#deployment','b-01');
  assert(!await page.locator('#lyrics').isVisible()&&await page.isDisabled('#lyrics'));
  assert(await page.locator('#duration').evaluate(el=>el.min==='1'&&el.max==='15'&&
    el.valueAsNumber>=5&&el.valueAsNumber<=10));
  assert.match(await page.innerText('#durationRange'),/от 1 до 15 с/);
  await page.fill('#duration','16');
  assert(await page.locator('#duration').evaluate(el=>el.validity.rangeOverflow));
  await page.fill('#duration','15');
  await click('submit');
  await shown('#feedback');
  assert.match(await page.innerText('#feedback'),/внешнюю обработку/);
  await layout('music-limits');
  await page.check('#sendOutside');
  await click('submit');
  await shown('#jobState[data-status=queued]');
  await close();

  await open('tts');
  await page.selectOption('#deployment','b-01');
  assert.equal(await page.inputValue('#voice'),'serena');
  await page.selectOption('#audioLanguage','Russian');
  await page.fill('#prompt','я'.repeat(17));
  await click('submit');
  assert.match(await page.innerText('#feedback'),/16/);
  await page.fill('#prompt','browser-speech');
  await click('submit');
  await shown('#feedback');
  assert.match(await page.innerText('#feedback'),/внешнюю обработку/);
  await page.check('#sendOutside');
  await click('submit');
  await shown('#appResult audio');
  assert(await page.locator('#appResult audio').evaluate(a=>a.paused&&!a.autoplay&&a.src.startsWith('blob:')));
  const [speech]=await Promise.all([page.waitForEvent('download'),page.locator('#appResult a').click()]);
  assert.deepEqual(fs.readFileSync(await speech.path()),wav);
  await layout('speech');
  await close();

  await open('stt');
  assert.match(await page.innerText('#audioHint'),/до 60 с/);
  await click('submit');
  await shown('#feedback');
  assert.match(await page.innerText('#feedback'),/аудиофайл/);
  await page.focus('#diarize');
  await page.keyboard.press('Space');
  assert(await page.isChecked('#diarize'));
  await page.selectOption('#deployment','b-01');
  assert(!await page.isChecked('#diarize')&&!await page.locator('#diarizeRow').isVisible());
  await page.selectOption('#audioLanguage','ru');
  await page.check('#sendOutside');
  await page.setInputFiles('#audioFile',{name:'private-upload.wav',mimeType:'audio/wav',buffer:wav});
  assert(!await page.isChecked('#sendOutside'));
  await click('submit');
  await shown('#feedback');
  assert.match(await page.innerText('#feedback'),/внешнюю обработку/);
  await page.focus('#sendOutside');
  await page.keyboard.press('Space');
  const [asr]=await Promise.all([page.waitForResponse(r=>r.url().endsWith('/audio/transcriptions')&&r.request().method()==='POST'),click('submit')]);
  if(asr.status()!==200)throw Error('ASR '+asr.status()+' '+(await asr.json()).error.code+' '+asr.request().headers()['content-type']);
  await shown('#appResult .reply, #feedback:not([hidden])');
  assert(await page.locator('#appResult .reply').isVisible(),await page.textContent('#feedback'));
  assert.equal(await page.innerText('#appResult .reply'),'Речь <b>здесь</b>');
  assert(!await page.locator('#appResult b').count());
  await layout('transcribe');
  await close();

  await open('stt');
  await page.check('#diarize');
  assert(!await page.locator('#sendOutside').isVisible());
  const clip={name:'private-upload.wav',mimeType:'audio/wav',buffer:wav};
  await page.setInputFiles('#audioFile',clip);
  await click('submit');
  await shown('#appResult .segment:first-child, #feedback:not([hidden])');
  assert.equal(await page.locator('#appResult .segment').count(),2,await page.textContent('#feedback'));
  const transcript=await page.innerText('#appResult');
  assert(transcript.includes('Голос <b>1</b>')&&transcript.includes('<i>Второй.</i>'));
  assert(transcript.includes('1:02,0')&&transcript.includes('0:02,2'));
  assert(!await page.locator('#appResult b, #appResult i').count());
  await layout('diarization');
  await close();

  for(const name of ['diarize','vad']){
    await open(name);
    assert.equal(await page.locator('#deployment option').count(),1);
    assert(!await page.locator('#sendOutside').isVisible());
    await page.setInputFiles('#audioFile',clip);
    await click('submit');
    await shown('#appResult .segment, #feedback:not([hidden])');
    const text=await page.innerText('#appResult');
    assert(text.includes('0:00,1')&&text.includes('0:01,5'),await page.textContent('#feedback'));
    assert(text.includes(name==='vad'?'Участков речи':'<b>One</b>'));
    assert(!await page.locator('#appResult b').count());
    await layout(name);
    await close();
  }
  await open('speaker');
  assert.equal(await page.locator('#deployment option').count(),1);
  assert.equal(await page.inputValue('#deployment'),'a-01');
  assert(!await page.locator('#sendOutside').isVisible());
  assert.equal(await page.innerText('#speakerWidth'),'256D');
  assert.match(await page.innerText('#audioHint'),/до 10 с/);
  await page.setInputFiles('#audioFile',{...clip,buffer:Buffer.alloc(16384)});
  await click('submit');
  await shown('#feedback');
  assert.match(await page.innerText('#feedback'),/слишком большой/);
  await page.setInputFiles('#audioFile',clip);
  await click('submit');
  await shown('#appResult:not([hidden]), #feedback:not([hidden])');
  const summary=await page.innerText('#appResult');
  assert(summary.includes('256D')&&summary.includes('90%')&&summary.includes('15%'),await page.textContent('#feedback'));
  assert(summary.includes('один говорящий')&&summary.includes('отпечаток'));
  assert(!/0[.,]0625|private-upload/.test(await page.innerHTML('#appResult')));
  assert(await page.evaluate(()=>document.querySelector('#appResult').getBoundingClientRect().bottom<=
    document.querySelector('#edit .footer').getBoundingClientRect().top+1),'speaker summary is covered by footer');
  await layout('speaker');
  await close();

  await open('image');
  assert.equal(await page.locator('#imageSize option').count(),5);
  assert(!await page.locator('#outsideRow').isVisible());
  await page.fill('#prompt','browser-image');
  await page.selectOption('#imageSize','256x256');
  await click('submit');
  await shown('#appResult img');
  await page.waitForFunction(()=>{
    const img=document.querySelector('#appResult img');
    return img?.complete&&img.naturalWidth===256&&img.naturalHeight===256;
  });
  await layout('image');
  await close();

  await open('image');
  await page.fill('#prompt','browser-square');
  await page.selectOption('#deployment','b-01');
  assert.deepEqual(await page.locator('#imageSize').evaluate(el=>Array.from(el.options,x=>x.value)),
    ['512x512','1024x1024']);
  assert.match(await page.innerText('#destination'),/Провайдер b .*IP.*платной/);
  await page.check('#sendOutside');
  await page.selectOption('#imageSize','512x512');
  assert(!await page.isChecked('#sendOutside'));
  await click('submit');
  await shown('#feedback');
  assert.match(await page.innerText('#feedback'),/внешнюю обработку/);
  await layout('image-limits');
  await page.focus('#sendOutside');
  await page.keyboard.press('Space');
  await click('submit');
  await page.waitForFunction(()=>document.querySelector('#appResult img')?.naturalWidth===512);
  await close();

  for(const mode of ['choice','noul','score','provider']){
    const external=mode==='provider',kind=external?'choice':mode;
    const choice=kind==='choice';
    await open('decision');
    await page.selectOption('#decisionProfile',external?'neuraldeep.decisions.v1':choice?'zato.decisions.v1':'typesafe.evaluate.v1');
    await page.selectOption('#decisionType',kind);
    await page.fill('#prompt','browser-state');
    await page.fill('#question','browser-instructions');
    if(choice)await page.fill('#criteria','technical\nbilling\nfraud');
    if(kind==='score')await page.fill('#criteria','Can wait\nToday\nBlocking');
    await click('submit');
    await page.waitForFunction(kind=>{
      const text=document.getElementById('appResult')?.innerText||'';
      if(kind==='provider')return text.includes('часть контекста')&&text.includes('сообщает модель')&&/76\s*%/.test(text);
      if(kind==='score')return text.includes('Blocking')&&/40\s*%/.test(text);
      return kind==='choice'?text.includes('billing')&&/70\s*%/.test(text):/88\s*%/.test(text);
    },mode);
    await layout('decision-'+mode);
    await close();
  }
  await click('logout');
  await shown('#login');
  assert(await page.evaluate(()=>!localStorage.length&&!sessionStorage.length));
  assert.deepEqual(errors,[]);
  console.log('PASS '+engine+' model forms, jobs, cancellation, ASR, speakers, private vectors, TTS, consent, WAV, PNG, decisions, 390/1366 px, storage');
}

(async()=>{
  const browser=await playwright[engine].launch();
  try{
    await run(await browser.newPage({locale:'ru-RU',viewport:{width:1366,height:844}}));
  }finally{await browser.close()}
})().catch(err=>{
  console.error((err.stack||err.message).replaceAll(op,'[operator]').replaceAll(key,'[data]'));
  process.exitCode=1;
});
