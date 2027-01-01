const assert=require('node:assert/strict');
const fs=require('node:fs');
const {op,admin,browser:engine}=JSON.parse(fs.readFileSync(0,'utf-8'));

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
        [...document.querySelectorAll('#tailnet, #netForm')].every(el=>el.scrollWidth<=el.clientWidth+1)),name);
      if(!process.env.ZATO_SHOTS)return;
      const buffer=await page.screenshot({animations:'disabled'});
      if(process.env.ZATO_SHOTS==='-')console.log('PNG',name,buffer.toString('base64'));
      else fs.writeFileSync(process.env.ZATO_SHOTS+'/'+name+'.png',buffer);
    };
    let config={hostname:'zato',api:true,console:false,https:true,tags:[],control_url:''};
    let status={state:'off',enabled:false,config},posted;
    await page.route('**/admin/v1/tailnet',async r=>{
      if(r.request().method()==='POST'){
        posted=r.request().postDataJSON();
        if(posted.action==='connect'){
          config=posted.config;
          status={state:'login',enabled:true,config,login_url:'https://login.example.com/confirm'};
        }else status={state:'off',config,enabled:false,remembered:posted.action==='disconnect'};
      }
      await r.fulfill({json:status});
    });
    await page.goto(admin+'/#overview');
    await page.fill('#token',op);
    await page.press('#token','Enter');
    await page.click('#networkLink');
    assert.equal(await page.inputValue('#netName'),'zato');
    assert.equal(await page.isChecked('#netConsole'),false);
    assert.equal(await page.isChecked('#netApi'),true);
    await shot('network');
    await page.fill('#netName','home-server');
    await page.selectOption('#netProvider','custom');
    await page.fill('#netServer','https://control.example.com');
    await page.click('#netForm summary');
    await page.fill('#netTags','tag:zato, tag:shared');
    await page.uncheck('#netTls');
    await page.check('#netConsole');
    assert(await page.isChecked('#netTls')&&await page.isDisabled('#netTls'));
    await page.setViewportSize({width:360,height:820});
    await page.waitForTimeout(2100);
    assert.equal(await page.inputValue('#netName'),'home-server');
    await page.evaluate(()=>scrollTo(0,0));
    await shot('net-mobile');
    await page.click('#netConnect');
    await page.waitForSelector('#netLogin');
    assert.deepEqual(posted.config,{hostname:'home-server',control_url:'https://control.example.com',tags:['tag:zato','tag:shared'],api:true,console:true,https:true});
    assert.equal(await page.getAttribute('#netLogin','rel'),'noopener noreferrer');
    status={state:'ready',config,enabled:true,ip:'100.64.0.4',dns:'home-server.example.com',certificate:'ready',api_url:'https://home-server.example.com/v1',console_url:'https://home-server.example.com'};
    await page.waitForSelector('#netAddress button');
    await shot('net-ready');
    await page.click('#netOff');
    await page.waitForSelector('#netForget');
    assert(await page.isDisabled('#netKey'));
    await page.click('#netForget');
    await page.click('#netConfirm button.danger');
    await page.waitForSelector('#netKey:enabled');
    assert.equal(posted.action,'logout');
    assert.deepEqual(errors,[]);
    console.log("PASS",engine,"network configuration, login, mobile, reconnect and forget");
  }finally{await browser.close()}
})().catch(err=>{console.error(err.message);process.exit(1)});
