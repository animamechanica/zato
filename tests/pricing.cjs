const assert=require('node:assert/strict');
const fs=require('node:fs');
const {op,admin,data,digest:key,browser:engine}=JSON.parse(fs.readFileSync(0,'utf-8'));

(async()=>{
  const browser=await require('playwright')[engine].launch();
  try{
    const page=await browser.newPage({locale:'ru-RU',reducedMotion:'reduce',viewport:{width:1280,height:840}});
    page.setDefaultTimeout(7500);
    const errors=[];
    page.on('pageerror',err=>errors.push(err.message));
    const shot=async name=>{
      await page.evaluate(()=>document.fonts.ready);
      assert(await page.evaluate(()=>document.documentElement.scrollWidth===innerWidth&&
        [...document.querySelectorAll('#detail,.spend,.costTable,.priceGrid,.split')]
          .every(el=>el.scrollWidth<=el.clientWidth+1)),name);
      if(!process.env.ZATO_SHOTS)return;
      const buffer=await page.screenshot({animations:'disabled'});
      if(process.env.ZATO_SHOTS==='-')console.log('PNG',name,buffer.toString('base64'));
      else fs.writeFileSync(process.env.ZATO_SHOTS+'/'+name+'.png',buffer);
    };
    const open=async model=>{
      await page.locator('tr[data-section=models]').filter({hasText:model}).first().locator('.more').click();
      await page.click('#editPrices');
      await page.waitForSelector('.priceGrid');
    };
    const saved=async()=>{
      await page.click('#submit');
      await page.waitForFunction(()=>document.getElementById('panel').hidden&&!history.state?.zatoPanel);
    };
    await page.goto(admin+'/#models');
    await page.fill('#token',op);
    await page.press('#token','Enter');
    await open('demo/chat');
    await page.fill('#rate-input_per_million','-1');
    await page.click('#submit');
    await page.waitForSelector('#feedback:not([hidden])');
    await page.fill('#rate-input_per_million','0,25');
    await page.fill('#rate-output_per_million','1');
    await page.fill('#reference-input_per_million','1');
    await page.fill('#reference-output_per_million','4');
    await shot('price-model');
    await saved();
    await open('demo/chat');
    assert.equal(await page.inputValue('#rate-input_per_million'),'0.25');
    await page.setViewportSize({width:360,height:800});
    await shot('price-mobile');
    await page.click('#cancel');
    await open('demo/stt');
    assert(!await page.locator('#rate-input_per_million').count());
    await page.fill('#reference-audio_per_minute','0.006');
    await shot('price-speech');
    await saved();
    await open('demo/tts');
    await page.waitForSelector('#rate-characters_per_million');
    await page.click('#cancel');
    const res=await page.request.post(data+'/v1/chat/completions',{headers:{authorization:'Bearer '+key},
      data:{model:'chat/default',messages:[{role:'user',content:'price fixture'}]}});
    assert.equal(res.status(),200);
    await page.click('nav a[href="#analytics"]');
    await page.waitForSelector('.spend');
    await page.selectOption('#compareView','prices');
    await page.click('[data-group="key_id"]');
    await page.waitForSelector('#report:not([aria-busy]) .costTable');
    await page.locator('.costTable').scrollIntoViewIfNeeded();
    assert.match(await page.innerText('.costTable tfoot'),/0,0000065.*0,000026.*0,0000195/s);
    await shot('cost-mobile');
    await page.setViewportSize({width:1280,height:840});
    await page.selectOption('#chooseMetric','estimated_usd');
    await page.locator('.spend').evaluate(el=>el.scrollIntoView({block:'start'}));
    await shot('cost-desktop');
    await page.click('.costTable .drill');
    await page.waitForSelector('.costTable .drill[aria-pressed=true]');
    await page.click('.costTable .drill');
    await page.waitForSelector('.costTable .drill[aria-pressed=false]');
    await page.selectOption('#compareView','traffic');
    await page.click('#refresh');
    await page.waitForSelector('#refresh:enabled');
    await page.click('nav a[href="#requests"]');
    await page.locator('tr[data-section=requests] .more').first().click();
    assert.match(await page.innerText('#detail'),/0,0000065/);
    assert.deepEqual(errors,[]);
    console.log('PASS model, ASR and TTS prices, request details, per-key savings and filter reset');
  }finally{await browser.close()}
})().catch(err=>{console.error(err.message);process.exitCode=1});
