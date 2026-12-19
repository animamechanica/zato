// Interactive operator walkthrough on disposable forms.py fixtures.
// Each line is a sequence of clicks, fills, selections or keys separated by " ; ".
const lines=require('node:readline').createInterface({input:process.stdin});
(async()=>{
  let browser,page,fixture;
  for await(const line of lines){
    if(!browser){
      fixture=JSON.parse(line);
      browser=await require('playwright')[fixture.browser].launch();
      page=await browser.newPage({viewport:{width:1050,height:760},reducedMotion:'reduce'});
      page.setDefaultTimeout(3500);
      page.on('pageerror',e=>console.error(e.message));
      await page.goto(fixture.admin);
      await page.fill('#token',fixture.op);
      await page.click('#login .primary');
      await page.waitForSelector('#workspace');
    }else if(line==='quit')break;
    else try{
      for(const command of line.split(' ; ')){
        const [action,arg,...rest]=command.split(' ');
        const value=rest.join(' ');
        if(action==='width')await page.setViewportSize({width:Number(arg),height:820});
        else if(action==='key')await page.keyboard.press(arg);
        else if(action==='reload')await page.reload();
        else if(action==='operator')await page.setInputFiles('#operatorFile',{
          name:'operator.key',mimeType:'application/json',buffer:Buffer.from(JSON.stringify({secret:fixture.op}))});
        else if(action==='fill')await page.fill(arg,value==='@origin'?fixture.origin:value);
        else if(action==='select')await page.selectOption(arg,value);
        else if(action==='text')await page.getByText(command.slice(5),{exact:true}).first().click();
        else if(action==='scroll')await page.locator(arg).first().scrollIntoViewIfNeeded();
        else if(action==='card')await page.setInputFiles('#cardFile',{name:'peer.json',mimeType:'application/json',
          buffer:Buffer.from(JSON.stringify({origin:fixture.origin,node:'peer',owner:'Alex',external:false,slots:2,
            window:{days:[0,1,2,3,4,5,6],start:0,end:24}}))});
        else if(command)await page.locator(command).first().click();
      }
    }catch(e){console.error(e.message.slice(0,200))}
    await page.waitForTimeout(300);
    console.log((await page.screenshot({animations:'disabled'})).toString('base64'));
  }
  await browser.close();
})().catch(err=>{console.error(err.message);process.exit(1)});
