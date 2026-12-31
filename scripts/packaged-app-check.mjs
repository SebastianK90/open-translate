// Uses the finished app as a user does: opens it from the tray, translates a text, a picture,
// a document and a selection, saves and quits. It controls the app over WebDriver, which Tauri
// allows on Linux with TAURI_WEBVIEW_AUTOMATION=true, and stands in for DeepL with a server on
// this computer. The caller points the name of DeepL's server to 127.0.0.1 and makes the app
// trust the certificate.
// node scripts/packaged-app-check.mjs <WebDriver program> <app> <folder with key.pem and cert.pem>
import assert from 'node:assert/strict';
import {spawn,spawnSync} from 'node:child_process';
import fs from 'node:fs';
import https from 'node:https';
import path from 'node:path';
import readline from 'node:readline';
import {setTimeout as sleep} from 'node:timers/promises';

const [driver,app,folder]=process.argv.slice(2),windows=process.platform==='win32',wayland=!!process.env.WAYLAND_DISPLAY,port=4455;
const fixture=name=>path.resolve('tests/fixtures',name),translated=text=>text.toUpperCase();
const requests=[];
const server=https.createServer({key:fs.readFileSync(path.join(folder,'key.pem')),cert:fs.readFileSync(path.join(folder,'cert.pem'))},async(request,response)=>{
  let body='';for await(const part of request)body+=part;
  const text=JSON.parse(body).text[0];requests.push(text);
  response.setHeader('Content-Type','application/json');
  response.end(JSON.stringify({translations:[{text:translated(text),detected_source_language:'DE'}]}));
});
await new Promise((resolve,reject)=>server.once('error',reject).listen(443,'127.0.0.1',resolve));
// Edge's driver is often a version ahead of the WebView2 that the system has.
const webdriver=spawn(driver,[`--port=${port}`,...windows?['--disable-build-check']:[]],{stdio:'inherit'});

async function call(method,url,body){
  const response=await fetch(`http://127.0.0.1:${port}${url}`,{method,body:body&&JSON.stringify(body),signal:AbortSignal.timeout(60_000)});
  const {value}=await response.json();
  if(!response.ok)throw new Error(`${method} ${url}: ${value.message||value.error}`);
  return value;
}
/** Asks until the answer is a yes. */
async function wait(what,ask,seconds=60){
  let last;
  for(const end=Date.now()+seconds*1000;Date.now()<end;await sleep(250))
    try{const value=await ask();if(value)return value;}catch(error){last=error;}
  throw new Error(`Waited in vain: ${what}${last?` (${last.message})`:''}`);
}
const saved=path.join(folder,'saved');fs.rmSync(saved,{recursive:true,force:true});fs.mkdirSync(saved);
let helper,answers;
/** Starts the program that is the desktop on Linux, or uses it on Windows. */
function start(...command){
  helper=spawn(command[0],command.slice(1),{stdio:['pipe','pipe','inherit']});
  answers=readline.createInterface({input:helper.stdout})[Symbol.asyncIterator]();
}
/** Sends it a command. */
async function desktop(command){
  helper.stdin.write(`${command}\n`);
  const {value,error}=JSON.parse((await answers.next()).value);
  if(error)throw new Error(`${command}: ${error}`);
  return value;
}
let session,program;
if(!windows)start('python3','scripts/desktop-stand-in.py',saved,fixture('ocr-german.png'));
const run=(script,...args)=>call('POST',`${session}/execute/sync`,{script,args});
const element=async css=>`${session}/element/${Object.values(await call('POST',`${session}/element`,{using:'css selector',value:css}))[0]}`;
const click=async css=>call('POST',`${await element(css)}/click`,{});
const type=async(css,text)=>call('POST',`${await element(css)}/value`,{text});
const result=()=>run("return document.getElementById('result-display').textContent");
const source=()=>run("return document.getElementById('source-text').value");
/** Whether a window is on the screen; on Linux the one that is in use here. */
const visible=(title='Open Translate')=>windows?desktop(`window ${title}`):run("return document.visibilityState==='visible'");
/** A click on the tray icon, or on Windows a second start, which opens the window of the first. */
const open=()=>windows?void spawn(app,{stdio:'inherit'}):desktop('click');
const message=()=>run("return document.getElementById('toast').textContent");
/** The main window and Quick Assist are there all the time, but not always visible. */
async function use(label){
  for(const handle of await call('GET',`${session}/window/handles`)){
    await call('POST',`${session}/window`,{handle});
    if(await run('return window.__TAURI_INTERNALS__.metadata.currentWindow.label')===label)return true;
  }
}

try{
  await wait('WebDriver',()=>call('GET','/status'));
  let options={'webkitgtk:browserOptions':{binary:app}};
  if(windows){
    // Edge's driver joins an app that runs already; it does not find the one it starts itself.
    // WebView2 opens this port when a policy in the registry says so.
    program=spawn(app,{stdio:'inherit'});
    const {Browser}=await wait('the window of the app',async()=>(await fetch('http://127.0.0.1:9222/json/version')).json());
    console.log(`The app runs with ${Browser}.`);
    start('powershell','-NoProfile','-ExecutionPolicy','Bypass','-File','scripts/desktop-windows.ps1',program.pid);
    options={browserName:'webview2','ms:edgeOptions':{debuggerAddress:'127.0.0.1:9222'}};
  }
  session=`/session/${(await call('POST','/session',{capabilities:{alwaysMatch:options}})).sessionId}`;
  await wait('the main window',()=>use('main'));
  const tray=windows?null:await wait('the tray icon',()=>desktop('tray'));
  if(tray){
    assert.deepEqual([tray.title,tray.icon,tray.menu.length],['Open Translate',[32,32,4096],3]);
    assert.match(tray.tooltip,/^\d+\.\d+\.\d+ · ./);
  }
  assert.equal(await visible(),false,'The app starts in the tray');
  await open();
  await wait('the open main window',()=>visible());
  console.log('The main window is there.');

  await type('#source-text','Guten Tag');
  await wait('the translation of a text',async()=>await result()===translated('Guten Tag'));
  console.log('A text is translated.');

  await click('[data-view=images]');
  await type('#image-input',fixture('ocr-german.png'));
  const expected=windows?/aus K.ln/:/Schöne Grüße aus Köln/;
  await wait('the text of a picture',async()=>expected.test(await source()));
  await wait('the translation of a picture',async()=>await result()===translated(await source()));
  console.log('A picture is read and translated.');

  if(!windows){
    await click('#clear');
    await click('#capture-screen');
    await wait('the choice of an area',async()=>await use('capture-select')&&await run("return !!document.getElementById('hint').textContent"));
    const [left,top,right,bottom]=await run("const r=document.getElementById('screen').getBoundingClientRect();return [r.left,r.top,r.right,r.bottom].map(Math.round)");
    const move=(x,y)=>({type:'pointerMove',duration:50,x,y});
    await call('POST',`${session}/actions`,{actions:[{type:'pointer',id:'mouse',actions:[move(left+2,top+2),{type:'pointerDown',button:0},move(right-2,bottom-2),{type:'pointerUp',button:0}]}]});
    await wait('the text of a screenshot',async()=>await use('main')&&await visible()&&expected.test(await source()));
    console.log('A screenshot is read.');
  }

  await click('[data-view=files]');
  const translate=async file=>{
    requests.length=0;
    await type('#document-input',fixture(file));
    await click('#document-start');
    await wait('the translation of a document',()=>run("return !!document.getElementById('document-save').offsetParent"),120);
  };
  await translate('pdf/without-text.pdf');
  const found=['Mietvertrag',/zweiten Obergeschoss/,/dritten Werktag/,'Heizung'].filter(text=>requests.some(request=>request.match(text)));
  assert.equal(found.length,4,`Of a PDF without text only this was read: ${JSON.stringify(requests)}`);
  console.log('A scanned document is translated.');
  await translate('pdf-positioned-cells.pdf');
  assert(requests.length>0,'The document was finished without a translation');
  console.log('A document is translated.');

  await click('#document-save');
  // Windows hides extensions, so the name is typed without one. The stand-in of Linux saves at once.
  if(windows)await wait('the dialog for saving',()=>desktop(`save ${path.join(saved,'Vertrag')}`));
  // The app starts in the language of the system: English on GitHub's Windows, German in the container.
  await wait('the message about the saved document',async()=>(windows?/saved/:/gespeichert/).test(await message()));
  const name=windows?'Vertrag.pdf':'pdf-positioned-cells_EN.pdf';
  assert.deepEqual(fs.readdirSync(saved).filter(name=>name!=='Screenshot.png'),[name]);
  const [original,pdf]=[fixture('pdf-positioned-cells.pdf'),path.join(saved,name)].map(file=>fs.readFileSync(file));
  assert(pdf.subarray(0,5).equals(original.subarray(0,5))&&!pdf.equals(original));
  console.log(`The document is saved as ${name}.`);

  if(windows)await desktop('copy Guten Abend');
  else{
    if(wayland)await wait('the shortcut',async()=>await desktop('shortcut')==='CTRL+ALT+d');
    // Both programs stay in the background, where they hold the selection.
    const [select,...options]=wayland?['wl-copy','--primary']:['xclip','-selection','primary'];
    spawnSync(select,options,{input:'Guten Abend',stdio:['pipe','ignore','inherit']});
    if(wayland)await desktop('press');else spawnSync('xdotool',['key','ctrl+alt+d'],{stdio:'inherit'});
  }
  await use('quick');
  await wait('the translation of a selection',async()=>await visible('Quick Assist')&&await run("return document.getElementById('quick-output').textContent")===translated('Guten Abend'));
  await click('#quick-close');
  await wait('the end of Quick Assist',async()=>!await visible('Quick Assist'));
  console.log('A selection is translated in Quick Assist.');

  await use('main');
  await click('#window-close');
  await wait('the closed main window',async()=>!await visible());
  await open();
  await wait('the main window once more',()=>visible());
  if(tray){
    await desktop(`menu ${tray.menu[2]}`);
    await wait('the end of the app',()=>desktop('tray').then(()=>false,()=>true));
  }
  console.log('The app closes to the tray and opens again.');
}catch(error){
  // What the page shows, and the last message of the app, which is gone after some seconds.
  if(session)console.error(await run("return document.body.innerText").catch(String),`\nLast message: ${await message().catch(String)}`);
  console.error(error);process.exitCode=1;
}finally{
  if(session)await call('DELETE',session).catch(()=>{});
  program?.kill();helper?.kill();webdriver.kill();server.closeAllConnections();server.close();
}
