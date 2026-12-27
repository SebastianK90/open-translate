// Uses the finished app as a user does: translates a text, reads a picture and translates a
// document. It controls the app over WebDriver, which Tauri allows on Linux with
// TAURI_WEBVIEW_AUTOMATION=true, and stands in for DeepL with a server on this computer. The
// caller points the name of DeepL's server to 127.0.0.1 and makes the app trust the certificate.
// node scripts/packaged-app-check.mjs <WebDriver program> <app> <folder with key.pem and cert.pem>
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import fs from 'node:fs';
import https from 'node:https';
import path from 'node:path';
import {setTimeout as sleep} from 'node:timers/promises';

const [driver,app,certificate]=process.argv.slice(2),windows=process.platform==='win32',port=4455;
const fixture=name=>path.resolve('tests/fixtures',name),translated=text=>text.toUpperCase();
const requests=[];
const server=https.createServer({key:fs.readFileSync(path.join(certificate,'key.pem')),cert:fs.readFileSync(path.join(certificate,'cert.pem'))},async(request,response)=>{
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
let session,program;
const run=(script,...args)=>call('POST',`${session}/execute/sync`,{script,args});
const element=async css=>`${session}/element/${Object.values(await call('POST',`${session}/element`,{using:'css selector',value:css}))[0]}`;
const click=async css=>call('POST',`${await element(css)}/click`,{});
const type=async(css,text)=>call('POST',`${await element(css)}/value`,{text});
const result=()=>run("return document.getElementById('result-display').textContent");
const source=()=>run("return document.getElementById('source-text').value");

try{
  await wait('WebDriver',()=>call('GET','/status'));
  let options={'webkitgtk:browserOptions':{binary:app}};
  if(windows){
    // Edge's driver joins an app that runs already; it does not find the one it starts itself.
    // WebView2 opens this port when a policy in the registry says so.
    program=spawn(app,{stdio:'inherit'});
    const {Browser}=await wait('the window of the app',async()=>(await fetch('http://127.0.0.1:9222/json/version')).json());
    console.log(`The app runs with ${Browser}.`);
    options={browserName:'webview2','ms:edgeOptions':{debuggerAddress:'127.0.0.1:9222'}};
  }
  session=`/session/${(await call('POST','/session',{capabilities:{alwaysMatch:options}})).sessionId}`;
  await wait('the main window',async()=>{
    for(const handle of await call('GET',`${session}/window/handles`)){
      await call('POST',`${session}/window`,{handle});
      if(await run("return document.visibilityState==='visible'&&!!document.getElementById('source-text')?.offsetParent"))return true;
    }
  });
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

  requests.length=0;
  await click('[data-view=files]');
  await type('#document-input',fixture('pdf-positioned-cells.pdf'));
  await click('#document-start');
  await wait('the translation of a document',()=>run("return !!document.getElementById('document-save').offsetParent"));
  assert(requests.length>0,'The document was finished without a translation');
  console.log('A document is translated.');
}catch(error){
  // What the page shows, and the last message of the app, which is gone after some seconds.
  if(session)console.error(await run("return `${document.body.innerText}\n\nLast message: ${document.getElementById('toast').textContent}`").catch(String));
  console.error(error);process.exitCode=1;
}finally{
  if(session)await call('DELETE',session).catch(()=>{});
  program?.kill();webdriver.kill();server.closeAllConnections();server.close();
}
