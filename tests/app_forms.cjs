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
        const modal=document.getElementById('modal');
        return document.documentElement.scrollWidth<=innerWidth&&modal.scrollWidth<=modal.clientWidth&&
          !tokens.some(t=>document.body.innerText.includes(t));
      },[op,key]),'overflow or exposed key in '+name+' '+width);
      if(process.env.ZATO_SHOTS==='-'){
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
    await page.locator('#modal').waitFor({state:'hidden'});
    await storage();
  };
  await page.goto(admin);
  await page.fill('#token',op);
  await page.click('#login .primary');
  await page.click('nav a[href="#models"]');

  const music=async(status)=>{
    await open('music');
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
  await close();

  await open('image');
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

  for(const kind of ['choice','noul','score']){
    const choice=kind==='choice';
    await open('decision');
    await page.selectOption('#decisionProfile',choice?'zato.decisions.v1':'typesafe.evaluate.v1');
    await page.selectOption('#decisionType',kind);
    await page.fill('#prompt','browser-state');
    await page.fill('#question','browser-instructions');
    if(choice)await page.fill('#criteria','technical\nbilling\nfraud');
    if(kind==='score')await page.fill('#criteria','Can wait\nToday\nBlocking');
    await click('submit');
    await page.waitForFunction(kind=>{
      const text=document.getElementById('appResult')?.innerText||'';
      if(kind==='score')return text.includes('Blocking')&&/40\s*%/.test(text);
      return kind==='choice'?text.includes('billing')&&/70\s*%/.test(text):/88\s*%/.test(text);
    },kind);
    await layout('decision-'+kind);
    await close();
  }
  await click('logout');
  await shown('#login');
  assert(await page.evaluate(()=>!localStorage.length&&!sessionStorage.length));
  assert.deepEqual(errors,[]);
  console.log('PASS '+engine+' model forms, jobs, cancellation, WAV, PNG, decisions, 390/1366 px, storage');
}

(async()=>{
  const browser=await playwright[engine].launch();
  try{
    await run(await browser.newPage({viewport:{width:1366,height:844}}));
  }finally{await browser.close()}
})().catch(err=>{
  console.error(err.message.replaceAll(op,'[operator]').replaceAll(key,'[data]'));
  process.exitCode=1;
});
