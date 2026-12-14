'use strict'
const $=id=>document.getElementById(id), invoke=window.__TAURI__.core.invoke;
const controls=['gain','limit','depth','recovery','floor','ceiling','delay'], units=['dB','dBFS','dB','秒','Hz','Hz','ms'];
const modes=[...document.querySelectorAll('nav button')];
const desc=['帯域を絞って、そのまま戻します。まず箱の鳴りやすい音を探します。','約2秒続いた音を狙って抑えます。疲労の強さが0なら抑制はオフです。','入力を遅らせて繰り返します。箱を軽くたたくと残響が分かります。','反復音も含め、約2秒続いた音を狙って抑えます。'];
let testing=false;
let list=[],demo=false,mode=1,session=0,phase='idle',armed=false,busy=false,epoch=0;
let db=x=>20*Math.log10(Math.max(1e-6,x||0)),clamp=x=>Math.min(1,Math.max(0,x));
function note(txt,warn=false){$('msg').textContent=txt;$('msg').className=warn?'warn':''}
function params(){return Object.fromEntries([['mode',mode],...controls.map(k=>[k,+$(k).value])])}
function update(){
 controls.forEach((k,j)=>$(k).previousElementSibling.textContent=$(k).value+' '+units[j]);
 const gain=+$('gain').value;
 $('gain').previousElementSibling.textContent=(gain>0?'+':'')+gain.toFixed(1)+' dB';
 $('trim').hidden=demo;
 $('fine').disabled=demo||gain< -4;
 $('fine').value=Math.max(-4,gain);
 $('down').disabled=gain<= -60;
 $('up').disabled=gain>=0;
 $('depth').disabled=$('recovery').disabled=!(mode%2);$('delay').disabled=mode<2;
 modes.forEach((b,i)=>b.classList.toggle('active',mode===i));$('explain').textContent=desc[mode];
}
function channels(){
 const d=list.find(x=>x.id===$('input').value);
 $('channel').replaceChildren(...Array.from({length:d?.channels||1},(_,i)=>new Option('IN '+(i+1)+(i<2?['　/　左','　/　右'][i]:''),i)))
}
function locks(){
 const running=phase==='running',lock=running||phase==='opening';
 for(let id of ['input','output','channel','route','real','demo','refresh'])$(id).disabled=lock||busy||demo&&['input','channel'].includes(id);
 $('connect').disabled=lock||busy||!$('output').value||!demo&&!$('input').value;
 $('connect').textContent=phase==='opening'?'接続中…':running?'接続中　✓':demo?'仮想鉄箱を再生':'入力を計測';
 $('preset').disabled=demo||armed||testing||phase==='opening';
 $('tone').hidden=demo;
 $('tone').disabled=!running||armed||testing||demo;
 $('arm').disabled=!running||testing;$('arm').classList.toggle('on',armed);
 $('arm').textContent=armed?'■　出力ミュート':demo?'試聴を再開':'アンプへの出力を開く';
 $('state').textContent='●　'+(phase==='opening'?'接続中':running?(armed?(demo?'試聴中':'出力中'):'入力計測・消音'):'待機中');
 $('state').style.color=armed?'#ffb078':'';
}
async function refresh(){
 busy=true;locks();note('オーディオ機器を確認中…')
 try{
  list=await Promise.race([invoke('devices'),new Promise((_,r)=>setTimeout(()=>r('機器の検出がタイムアウトしました'),8000))]);
  for(let id of ['input','output']){
   const e=$(id),old=e.value,ds=list.filter(d=>d.input===(id==='input'));
   e.replaceChildren(new Option(ds.length?'機器を選択してください':'機器が見つかりません',''),...ds.map(d=>new Option(d.name+'　'+d.channels+'ch',d.id)));
   if(ds.some(d=>d.id===old))e.value=old;
  }
  channels();invoke('ready',{inputs:list.filter(x=>x.input).length,outputs:list.filter(x=>!x.input).length});note('入出力を選択してください。USB機器を後からつないだ場合は「再検出」を押します。')
 }catch(e){note(String(e),true)}finally{busy=false;locks()}
}
function select(d){
 demo=d;$('demo').classList.toggle('active',d);$('real').classList.toggle('active',!d);
 $('hint').textContent=d?'マイクは使いません。6つの仮想共振器を励振します。ゲインは試聴音量のみに作用します。':'アンプの音量を絞り、USB機器のダイレクトモニターを切ってから接続してください。';
 $('gain').value=d?-12:-36;$('limit').value=d?-18:-26;
 $('gain').parentNode.firstChild.textContent=d?'試聴ゲイン ':'戻しゲイン ';update();locks()
}
function show(r={}){
 const route=['L+R','L','R'][+$('route').value];
 $('inputLabel').textContent=demo?'仮想入力':'IN '+(1+Number($('channel').value));
 $('outputLabel').textContent='OUT '+route+(testing?' テスト':armed?'':' 消音');
 $('balance').textContent=demo?'仮想鉄箱':testing?'テスト音を送信中':!armed?'FB 消音中':Number.isFinite(r.balance)?'入出力差 '+r.balance.toFixed(1)+' dB':'入出力差 —';
 $('hot').textContent=r.hot?'入力過大 ↓6 dB':'';
 if(testing)$('state').textContent='●　テスト音';

 for(const [k,v] of [['in',r.peak],['out',r.out]]){
  $(k+'Db').textContent=(v>1e-5?db(v).toFixed(1):'—')+' dBFS';$(k+'Bar').style.transform='translateX('+(100*clamp((db(v)+72)/72))+'%)'
 }
 $('hz').textContent=r.freq?r.freq.toFixed(1):'—';$('red').textContent=(r.reduction||0).toFixed(1);
 $('drops').textContent='DROPS　'+(r.drops||0);
 $('limiting').textContent=r.armed?'自動 −'+(r.retreat||0).toFixed(1)+' dB  /  LIMIT −'+(r.limiting||0).toFixed(1)+' dB':'48 kHz   /   MONO';
 $('limiting').style.color=r.limiting>6?'#ffb078':'';
 const held=(r.notches||[]).filter(f=>f>0).map(f=>f.toFixed(1));
 $('notches').textContent=held.length?'抑制中 '+held.slice(0,2).join(' / ')+' Hz'+(held.length>2?' ほか'+(held.length-2):''):'';
 $('notches').title=held.join(' / ');
 let t=Math.floor(r.seconds||0);document.querySelector('time').textContent=[Math.floor(t/60),t%60].map(x=>String(x).padStart(2,'0')).join(':')
 const c=document.querySelector('canvas'),g=c.getContext('2d'),w=c.width/24;
 g.clearRect(0,0,c.width,c.height);g.font='22px Consolas';g.textAlign='center';
 for(let k=0;k<24;k++){
  const h=215*clamp((db(r.levels?.[k])+84)/84),x=k*w+w/2;
  g.fillStyle='#1e2e2b';g.fillRect(x-17,8,34,216);
  g.fillStyle='#96e5c1';g.fillRect(x-17,224-h,34,h);
  if(k%3===0){g.fillStyle='#a1b4ac';g.fillText(Math.round(45*2**(k/4)),x,265)}
 }
 g.beginPath();for(let k=0;k<24;k++)g.lineTo((k+.5)*w,9+210*clamp((r.cuts?.[k]||0)/36));g.lineWidth=4;g.strokeStyle='#ffb078';g.stroke()
}
async function stop(text='停止しました',warn=false){
 testing=false;epoch++;session=0;armed=false;phase='idle';locks();show();note(text,warn);
 try{await invoke('stop')}catch(e){note('停止エラー。アプリを閉じてください。',true)}
}
async function connect(){
 const token=++epoch;phase='opening';locks();note('選択したデバイスを開いています…');
 const setup={demo,input:$('input').value,output:$('output').value,channel:+$('channel').value,route:+$('route').value};
 try{
 const id=await invoke('start',{setup,params:params()});if(token!==epoch)return;session=id;
 async function tick(){
  if(token!==epoch)return;
  try{
   const r=await invoke('poll',{id,params:params()});if(token!==epoch)return;
   if(!['opening','running'].includes(r.phase)){stop(r.message||'停止しました',true);return}
   if(phase!==r.phase||armed!==r.armed||testing!==!!r.testing){
    testing=!!r.testing;
    phase=r.phase;armed=r.armed;locks();note(armed?(demo?'仮想鉄箱の試聴中です。':'出力中です。急に音が大きくなったら Esc で停止。'):'FB は消音中です。アンプを絞ってから出力テストで配線を確認できます。',armed&&!demo)
   }
   show(r);setTimeout(tick,70)
  }catch(e){if(token===epoch)stop(String(e),true)}
 }
 tick()
 }catch(e){if(token===epoch)stop(String(e),true)}
}
$('tone').onclick=async()=>{
 if(armed||demo||testing||phase!=='running')return;
 testing=true;locks();
 try{await invoke('tone',{id:session})}catch(e){testing=false;locks();note(String(e),true)}
};
$('arm').onclick=async()=>{try{await invoke('arm',{id:session,value:!armed})}catch(e){stop(String(e),true)}}
$('real').onclick=()=>select(false);$('demo').onclick=()=>select(true);$('refresh').onclick=refresh;
$('channel').onchange=$('route').onchange=()=>show();$('input').onchange=()=>{channels();locks();show()};$('output').onchange=locks;$('connect').onclick=connect;
$('panic').onclick=()=>stop();document.onkeydown=e=>{if(e.key==='Escape'){e.preventDefault();stop()}};
$('reset').onclick=()=>{stop('停止し、初期値に戻しました');controls.forEach(k=>$(k).value=$(k).defaultValue);mode=1;select(demo)};
modes.forEach((b,i)=>b.onclick=()=>{mode=i;update()});
controls.forEach(k=>$(k).oninput=update);
$('preset').onclick=()=>{if(armed||testing||demo)return;$('gain').value=-2;update()};
$('fine').oninput=()=>{$('gain').value=$('fine').value;update()};
$('down').onclick=()=>{$('gain').stepDown();update()};
$('up').onclick=()=>{$('gain').stepUp();update()};
select(false);show();refresh();
