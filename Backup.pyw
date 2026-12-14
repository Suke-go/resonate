"""Local backup controls for Resonate on Windows without WebView2."""
import json, subprocess,sys,tkinter as tk
from tkinter import ttk,messagebox
from pathlib import Path
from queue import Queue,Empty
from threading import Thread

root=tk.Tk()
root.title('Resonate  /  USB Audio')
root.configure(bg='#101817')
root.geometry('840x648')
root.minsize(770,610)
test='--test' in sys.argv
if test:root.withdraw()
mint='#a7edcd'
bg='#101817'
fg='#e7edeb'
amber='#ffb078'
style=ttk.Style()
style.theme_use('clam')
style.configure('.',font=('Yu Gothic UI',10),padding=4)
style.configure('TLabel',background=bg,foreground=fg)
style.configure('TButton',background='#203d35',foreground=mint,padding=7)
style.map('TButton',background=[('active','#345346')],foreground=[('disabled','#718580')])
style.configure('TFrame',background=bg)
style.configure('TScale',background=mint,troughcolor='#39574c')
style.configure('Red.TButton',background='#4a2b25',foreground='#ffb19e')
style.configure('TCheckbutton',background=bg,foreground=mint)
style.map('TCheckbutton',background=[('active','#152a25')])
try:
 proc=subprocess.Popen([str(Path(__file__).with_name('Resonate.exe')),'--panel'],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,creationflags=subprocess.CREATE_NO_WINDOW)
except OSError as e:
 messagebox.showerror('Resonate',str(e));sys.exit(1)
q=Queue()
def read():
 for row in proc.stdout:
  try:q.put(json.loads(row))
  except Exception:break
 q.put({'error':'音声エンジンが停止しました'})
Thread(target=read,daemon=True).start()
def rpc(cmd,**data):
 proc.stdin.write((json.dumps(dict(cmd=cmd,**data))+'\n').encode())
 proc.stdin.flush()
 try:v=q.get(timeout=4 if cmd=='devices' else 1)
 except Empty:
  proc.kill()
  raise RuntimeError('接続タイムアウト。再起動してください')
 if 'error' in v:raise RuntimeError(v['error'])
 return v['ok']
def label(parent,text,**kwargs):
 x=ttk.Label(parent,text=text,**kwargs);x.pack(fill='x');return x
def btn(parent,text,fn,red=False):
 b=ttk.Button(parent,text=text,command=fn,style='Red.TButton' if red else 'TButton');b.pack(fill='x',pady=4);return b
def combo(parent,title,values=()):
 label(parent,title)
 b=ttk.Combobox(parent,state='readonly',values=values,width=30)
 b.pack(fill='x',pady=(0,5))
 if values:b.current(0)
 return b
top=ttk.Frame(root);top.pack(fill='x',padx=18,pady=(8,4))
ttk.Label(top,text='RESONATE    /    FEEDBACK',font=('Consolas',18,'bold'),foreground=mint).pack(side='left')
ttk.Button(top,text='■   停止    Esc',style='Red.TButton',command=lambda:stop()).pack(side='right')
status=label(root,'',foreground=amber,anchor='center')
body=ttk.Frame(root);body.pack(fill='both',expand=True,padx=15)
a=ttk.Frame(body);a.pack(side='left',fill='both',padx=4)
b=ttk.Frame(body);b.pack(side='right',expand=True,fill='both',padx=10)
demo=tk.BooleanVar()
def use_demo():
 sliders['gain'].set(-12 if demo.get() else -36)
 sliders['limit'].set(-18 if demo.get() else -26)
 locked(False)
check=ttk.Checkbutton(a,text='仮想鉄箱（入力不要）',variable=demo,command=use_demo)
check.pack(anchor='w')
inp=combo(a,'入力デバイス')
ch=combo(a,'入力チャンネル',['IN 1'])
out=combo(a,'出力デバイス')
route=combo(a,'出力チャンネル',['L  /  1','R  /  2','L + R'])
refresh=btn(a,'機器を再検出',lambda:devices())
connect=btn(a,'入力を計測',lambda:begin())
arm=btn(a,'出力を開く',lambda:toggle(),True)
label(a,'アンプを絞り、Direct Monitor を切る。\nEsc はこの画面が前面のときに有効。',foreground=amber)
modes=combo(b,'自己再生方式',['01   基本 FB','02   疲労と回復','03   反復','04   疲労と反復'])
modes.current(1)
meters=label(b,'',font=('Consolas',12),foreground=mint)
canvas=tk.Canvas(b,height=95,bg='#0b1010',highlightthickness=0);canvas.pack(fill='x',pady=4)
sliders={}
for k,name,lo,hi,init in [('gain','ゲイン dB',-60,0,-36),('limit','上限 dBFS',-42,-12,-26),('depth','疲労 dB',0,36,18),('recovery','回復 秒',3,120,8),('delay','反復 ms',70,1800,430),('floor','低域 Hz',35,300,55),('ceiling','高域 Hz',350,2400,900)]:
 f=ttk.Frame(b);f.pack(fill='x',pady=3)
 ttk.Label(f,text=name,width=12).pack(side='left')
 n=ttk.Label(f,width=6,anchor='e');n.pack(side='right')
 x=ttk.Scale(f,from_=lo,to=hi,command=lambda val,n=n,k=k:n.configure(text=str(round(float(val),1) if k=="gain" else round(float(val)))))
 x.pack(fill='x',side='left',expand=True,pady=4);x.set(init);sliders[k]=x
label(b,'緑  入力の強さ　　橙  疲労の深さ　　45 Hz → 2.42 kHz')
session=0;armed=False
def params():return dict(mode=modes.current(),**{k:round(x.get(),1) if k=="gain" else round(x.get()) for k,x in sliders.items()})
def locked(lock):
 for x in [inp,ch,out,route]:x.config(state='disabled' if lock or (demo.get() and x in (inp,ch)) else 'readonly')
 for x in [check,refresh,connect]:x.config(state='disabled' if lock else 'normal')
 connect.config(text='仮想鉄箱を再生' if demo.get() else '入力を計測')
 arm.config(state='disabled',text='出力を開く')
def channel(*args):
 n=inputs[inp.current()]['channels'] if inp.current()>=0 else 1
 ch['values']=[f'IN {j+1}' for j in range(n)];ch.current(0)
inp.bind('<<ComboboxSelected>>',channel)
def devices():
 global inputs,outputs
 try:
  ds=rpc('devices');inputs=[d for d in ds if d['input']];outputs=[d for d in ds if not d['input']]
  for x,devs in [(inp,inputs),(out,outputs)]:
   x.set('');x['values']=[d['name'] for d in devs]
  channel();status.config(text=f'入力 {len(inputs)} 件   /   出力 {len(outputs)} 件　　使用する機器を選択してください')
 except Exception as e:stop(str(e))
def stop(msg='停止しました'):
 global session,armed
 session=0;armed=False
 try:rpc('stop')
 except Exception as e:msg=str(e)
 status.config(text=msg);locked(False);canvas.delete('all');meters.config(text='IN  —     OUT  —     Hz  —')
def begin():
 global session
 if out.current()<0 or (not demo.get() and inp.current()<0):
  status.config(text='使用する機器を選択してください');return
 try:
  setup=dict(demo=demo.get(),input='' if demo.get() else inputs[inp.current()]['id'],output=outputs[out.current()]['id'],channel=ch.current(),route=[1,2,0][route.current()])
  session=rpc('start',setup=setup,params=params())
  locked(True);status.config(text='接続中…')
 except Exception as e:stop(str(e))
def toggle():
 try:rpc('arm',id=session,value=not armed)
 except Exception as e:stop(str(e))
def tick():
 global armed
 if session:
  try:
   r=rpc('poll',id=session,params=params())
   if r['phase']=='running':
    armed=r['armed'];arm.config(state='normal',text='■ ミュート' if armed else '出力を開く')
    status.config(text=('出力中　' if armed else '消音・計測中　')+f"{int(r['seconds'])} 秒　 DROPS {r['drops']}")
    import math
    def db(x):return 20*math.log10(max(1e-6,x))
    meters.config(text=f"IN {db(r['peak']):5.1f}   OUT {db(r['out']):5.1f} dBFS   {r['freq']:.1f} Hz")
    canvas.delete('all');w=canvas.winfo_width()/24
    for i,(v,cut) in enumerate(zip(r['levels'],r['cuts'])):
     h=max(0,84+db(v));canvas.create_rectangle(i*w,93-h,(i+1)*w-3,93,fill=mint,width=0)
     canvas.create_rectangle(i*w,2,(i+1)*w-3,4+min(88,cut*2.3),fill=amber,width=0)
   elif r['phase']!='opening':stop(r['message'])
  except Exception as e:stop(str(e))
 root.after(90,tick)
def close():
 stop();proc.stdin.close();root.destroy()
root.protocol('WM_DELETE_WINDOW',close)
root.bind('<Escape>',lambda e:stop())
stop();devices()
if test:
 assert inputs is not None and outputs
 print(status.cget('text'))
 assert params()['mode']==1
 session=rpc('start',setup=dict(input='',output='invalid',demo=True,route=1,channel=0),params=params())
 root.after(800,lambda:print(status.cget('text')))
 root.after(1000,close)
tick();root.mainloop()
