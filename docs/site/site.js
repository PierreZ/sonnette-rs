// The animations of the site. Each block runs only on the page that has its element.
{
const $=id=>document.getElementById(id);
const still=matchMedia('(prefers-reduced-motion:reduce)').matches;
const names=['A','B','C'],colours=['a','b','c'];
const sum=xs=>xs.reduce((x,y)=>x+y,0);
const fmt=x=>String(Math.round(x*10)/10);

// Calls step(seconds) at each frame while `el` is on the screen and not paused.
const run=(el,button,step)=>{
  let playing=!still,visible=false,last=0,id=0;
  const frame=now=>{const dt=Math.min(.1,(now-last)/1000);last=now;step(dt);id=requestAnimationFrame(frame)};
  const update=()=>{cancelAnimationFrame(id);button.textContent=playing?'Pause':'Play';
    if(playing&&visible){last=performance.now();id=requestAnimationFrame(frame)}};
  button.onclick=()=>{playing=!playing;update()};
  const seen=new IntersectionObserver(e=>{visible=e[0].isIntersecting;update()});seen.observe(el);
  update()};
// Buttons that pick one of several states, and go through them alone until one is pressed.
const choose=(el,labels,show,wait)=>{
  const row=el.querySelector('.row');let at=0,timer=0;
  row.innerHTML=labels.map(l=>`<button>${l}</button>`).join('');
  const buttons=[...row.children];
  const go=i=>{at=i;buttons.forEach((b,j)=>b.setAttribute('aria-pressed',j===i));show(i)};
  buttons.forEach((b,i)=>b.onclick=()=>{seen.disconnect();clearInterval(timer);go(i)});
  const seen=new IntersectionObserver(e=>{clearInterval(timer);if(e[0].isIntersecting&&!still)timer=setInterval(()=>go((at+1)%labels.length),wait)});
  seen.observe(el);go(0)};
// FairShare and ProportionalShare of docs/design/algorithms.md, in exact numbers.
const fair=(cap,wants)=>{const out=[];let left=cap,n=wants.length;
  for(const i of wants.map((_,i)=>i).sort((i,j)=>wants[i]-wants[j])){out[i]=Math.min(wants[i],left/n);left-=out[i];n--}
  return out};
const proportional=(cap,wants)=>{const eq=cap/wants.length;if(sum(wants)<=cap)return wants;
  const sure=wants.map(w=>Math.min(w,eq)),extra=cap-sum(sure),need=sum(wants)-sum(sure);
  return wants.map((w,i)=>sure[i]+(w-sure[i])*extra/need)};

// What every moving figure is made of: shapes, dots that follow a path, and requests that are refused.
const B=(x,y,w,h,cls='bx',k='')=>`<rect class="${cls}" x="${x}" y="${y}" width="${w}" height="${h}"${k&&` data-k="${k}"`}/>`;
const T=(x,y,text,cls='m',k='')=>`<text class="${cls}" x="${x}" y="${y}"${k&&` data-k="${k}"`}>${text}</text>`;
const P=(d,cls='ln')=>`<path class="${cls}" d="${d}"/>`;
const mark={
  ok:'<circle class="fa" cx="7" cy="7" r="6"/>',no:'<path class="d-x" d="M2 2L12 12M12 2L2 12"/>',
  ask:'<rect class="d-m" x="2" y="2" width="10" height="10"/>',lease:'<rect class="d-m full" x="2" y="2" width="10" height="10"/>',b:'<circle class="fb" cx="7" cy="7" r="6"/>'};
const legend=list=>`<p class="legend">${list.map(([k,text])=>`<span><svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">${mark[k]}</svg> ${text}</span>`).join(' ')}</p>`;
const usual=[['ok','allowed'],['no','refused']];
// A box that fills up, with a line for the capacity. `room` is how much more than the capacity it can show.
const tank=(x,y,w,h,k,room=1.8)=>B(x,y,w,h)+B(x,y,w,0,'fc',k)+P(`M${x-6} ${y+h-h/room}h${w+12}`,'ln thick');

// `states` are buttons that pick one situation. They follow each other alone until one is pressed.
const scene=(el,{w=560,h,label,art,states=[],keys=usual,controls='',every=8,enter=()=>{},step,warm=40})=>{
  el.innerHTML=`<div class="row"><button></button>${states.map(s=>`<button data-state>${s}</button>`).join('')}${controls}</div>`
    +`<svg viewBox="0 0 ${w} ${h}" role="img" aria-label="${label}">${art}<g></g></svg>${legend(keys)}<p class="say"></p>`;
  const buttons=[...el.querySelectorAll('[data-state]')],layer=el.querySelector('svg:not(p svg)>g:last-child'),text=el.querySelector('.say'),found={};
  let items=[],alone=true,clock=0,words='';
  const s={at:0,
    q:k=>found[k]??=el.querySelector(`[data-k="${k}"]`),
    put:(k,v)=>{const e=s.q(k);if(e.textContent!==String(v))e.textContent=v},
    size:(k,width)=>s.q(k).setAttribute('width',Math.max(0,width)),
    fill:(k,x,y0,h,room=1.8)=>{const e=s.q(k),v=Math.min(1,x/room)*h;e.setAttribute('height',v);e.setAttribute('y',y0+h-v);e.style.fill=x>1.01?'var(--bad)':'var(--c)'},
    say:html=>{if(html!==words)text.innerHTML=words=html},
    // A dot along `points` during `time` seconds, then `done`.
    go:(points,cls,time,done,extra={})=>{
      const parts=points.slice(1).map((p,i)=>Math.hypot(p[0]-points[i][0],p[1]-points[i][1])),all=sum(parts);
      items.push({at:0,time,done,cls,...extra,where:f=>{let left=f*all,i=0;while(i<parts.length-1&&left>parts[i])left-=parts[i++];
        const g=parts[i]?left/parts[i]:0,[a,b]=[points[i],points[i+1]];return[a[0]+(b[0]-a[0])*g,a[1]+(b[1]-a[1])*g]}})},
    no:(x,y,dx=-26,dy=44)=>items.push({at:0,time:.9,no:true,where:f=>[x+dx*f,y+dy*f]}),
    clear:()=>items=[],
    pick:i=>{s.at=i;clock=0;buttons.forEach((b,j)=>b.setAttribute('aria-pressed',j===i));enter(s)},
    next:()=>s.pick(alone&&buttons.length?(s.at+1)%buttons.length:s.at)};
  const tick=dt=>{
    if(every&&alone&&buttons.length&&(clock+=dt)>every)s.next();
    step(s,dt);
    const ended=[];items=items.filter(d=>{d.at+=dt;if(d.at<d.time)return true;if(d.done)ended.push(d.done);return false});ended.forEach(f=>f());
    layer.innerHTML=items.map(d=>{const f=d.at/d.time,[x,y]=d.where(f).map(v=>+v.toFixed(1));
      return d.no?`<path class="d-x" opacity="${(1-f*f).toFixed(2)}" d="M${x} ${y}m-6 -6l12 12m0 -12l-12 12"/>`
        :d.ask?`<rect class="${d.ask===2?'d-m full':'d-m'}" x="${x-7}" y="${y-7}" width="14" height="14"/>`:`<circle class="${d.cls}" cx="${x}" cy="${y}" r="6"/>`}).join('')};
  buttons.forEach((b,i)=>b.onclick=()=>{alone=false;s.pick(i)});
  s.pick(0);
  for(let i=0;i<warm;i++){clock=0;tick(.05)}          // starts with a full picture
  run(el,el.querySelector('button'),tick);
  return s};
// Regular arrivals: calls `f` `rate` times per second.
const every=(o,rate,dt,f)=>{o.due=Math.min(o.due??Math.random(),1/rate)-dt;while(rate>0&&o.due<=0){o.due+=1/rate;f()}};
const bucket=(o,rate,dt,max=2)=>o.tokens=Math.min(max,(o.tokens??max)+rate*dt);
const take=o=>o.tokens>=1&&(o.tokens--,true);

// Demand on the left, a limit in the middle, what is allowed on the right. One lane for each machine or partition.
const lanes=(id,{names:lane,colour=['a','a','a','a'],unit,max,sink,label,states,wait=8})=>{
  const n=lane.length,y=lane.map((_,i)=>74+i*88),h=y[n-1]+56,bar=136;
  const now=lane.map((_,i)=>({limit:states[0].limit[i]}));
  scene($(id),{h,label,states:states.map(s=>s.name),every:wait,
    art:T(48,24,'Sent','s m')+T(280,24,states[0].middle??'Limit','s m')+T(508,24,'Allowed','s m')
      +y.map((y,i)=>B(0,y-26,96,52,'f'+colour[i])+T(48,y+6,'','w h m','w'+i)+B(200,y-38,160,76)+T(280,y-15,lane[i],'h m','n'+i)
        +B(212,y-6,bar,12,'zn')+B(212,y-6,0,12,'f'+colour[i],'u'+i)+`<path class="ln thick" data-k="l${i}"/>`+T(280,y+28,'','s m','t'+i)).join('')
      +`<rect style="fill:var(--box)" x="456" y="36" width="104" height="${h-54}"/>`+T(508,h/2,'','w h m big','all')+T(508,h/2+24,sink,'w m'),
    enter:s=>states[s.at].names?.forEach((name,i)=>s.put('n'+i,name)),
    step:(s,dt)=>{const {demand,limit,text}=states[s.at];let all=0;
      now.forEach((o,i)=>{
        o.limit+=(limit[i]-o.limit)*Math.min(1,dt*2.5);if(Math.abs(limit[i]-o.limit)<max/400)o.limit=limit[i];
        const used=Math.min(demand[i],o.limit);all+=used;bucket(o,o.limit/unit,dt);
        every(o,demand[i]/unit,dt,()=>s.go([[96,y[i]],[200,y[i]]],'f'+colour[i],.7,()=>take(o)?s.go([[360,y[i]],[456,y[i]]],'f'+colour[i],.7):s.no(190,y[i])));
        s.put('w'+i,demand[i]);s.size('u'+i,used/max*bar);s.q('l'+i).setAttribute('d',`M${212+o.limit/max*bar} ${y[i]-10}v20`);
        s.put('t'+i,`${Math.round(used)} of ${Math.round(o.limit)}`)});
      s.put('all',Math.round(all));s.say(text)}})};

if($('problem-live')){
  const demand=[9,3,2],capacity=10,y=[76,176,276],rate={v:0};let cells;
  scene($('problem-live'),{h:330,states:['No limits','Each machine has a lease'],label:'Requests of three tenants reach three machines, which all use one shared service',
    art:T(48,24,'Tenants','s m')+T(270,24,'Machines','s m')+T(490,24,'Shared service','s m')
      +y.map((y,i)=>B(0,y-26,96,52,'f'+colours[i])+T(48,y+6,names[i],'w h m')+B(200,y-32,140,64)+T(270,y+6,'Machine '+(i+1),'h m')).join('')
      +tank(440,44,100,232,'fill')+T(490,310,'','h m','sum'),
    enter:()=>cells=demand.map(()=>y.map(()=>({tokens:1}))),
    step:(s,dt)=>{const quota=s.at?fair(capacity,demand):[99,99,99];
      rate.v*=Math.exp(-dt/1.5);cells.forEach((row,i)=>row.forEach(c=>bucket(c,quota[i]/3,dt)));
      demand.forEach((d,i)=>every(cells[i],d,dt,()=>{const m=cells[i].turn=((cells[i].turn??i)+1)%3;
        s.go([[96,y[i]],[200,y[m]]],'f'+colours[i],.8,()=>take(cells[i][m])?s.go([[340,y[m]],[440,y[m]]],'f'+colours[i],.7,()=>rate.v+=1/1.5):s.no(190,y[m]))}));
      const v=s.at?Math.min(rate.v,capacity):rate.v;
      s.fill('fill',v/capacity,44,232);s.put('sum',`${Math.round(v)} per second`);
      s.say(s.at?'<b>Each machine refuses what is over its lease.</b> The leases add up to 10, so the service is safe, and no machine asked another one.'
        :'<b>14 per second arrive, and the service can take 10.</b> No machine sees that alone: each one receives about 5.')}})}

if($('split'))lanes('split',{names:['Machine 1','Machine 2','Machine 3','Machine 4'],unit:10,max:80,sink:'of 100',label:'Requests reach four machines, each with a limit',states:[
  {name:'A fixed limit each',demand:[70,10,5,5],limit:[25,25,25,25],text:'<b>45 allowed, 45 refused.</b> Machine 1 is at its limit of 25, while the three others barely use theirs.'},
  {name:'Limits that follow the demand',demand:[70,10,5,5],limit:[75,12,7,6],text:'<b>All 90 allowed.</b> The limits still add up to 100.'}]});

const table={names:['P1','P2','P3','P4'],unit:100,max:1050,sink:'of 3200'};
if($('uneven'))lanes('uneven',{...table,label:'Requests reach four partitions with a limit of 800 each',states:[
  {name:'Even load',demand:[400,300,300,300],limit:[800,800,800,800],text:'<b>All 1300 allowed.</b> The table bought 3200, 800 for each partition.'},
  {name:'Popular keys in P1',demand:[1000,100,100,100],limit:[800,800,800,800],text:'<b>200 refused.</b> The table still uses only 1100 of its 3200 units, but the popular keys all live in P1.'}]});
if($('dilute'))lanes('dilute',{...table,names:['P1','No partition yet'],sink:'units',label:'A partition is split in two, and each half gets half of the limit',states:[
  {name:'Before the split',names:['P1','No partition yet'],demand:[700,0],limit:[800,0],text:'<b>All 700 allowed.</b> P1 has a popular key, and a limit of 800.'},
  {name:'After the split',names:['P1a, popular key','P1b'],demand:[700,0],limit:[400,400],text:'<b>300 refused.</b> P1 grew too big and was split. The popular key did not get colder, and its half of the limit is 400.'}]});
if($('adapt'))lanes('adapt',{...table,label:'The limit of a throttled partition is raised, then the partition moves to another node',wait:6,states:[
  {name:'1. Throttled',names:['P1, node 1','P2, node 2','P3, node 3','P4, node 4'],demand:[1000,100,100,100],limit:[800,800,800,800],text:'<b>P1 refuses 200, and the table is under its limit.</b> The controller compares what is used with what was bought.'},
  {name:'2. Limit raised',names:['P1, node 1','P2, node 2','P3, node 3','P4, node 4'],demand:[1000,100,100,100],limit:[1000,800,800,800],text:'<b>The controller raises the limit of P1,</b> with a proportional control. Requests were refused until now.'},
  {name:'3. Partition moved',names:['P1, node 5','P2, node 2','P3, node 3','P4, node 4'],demand:[1000,100,100,100],limit:[1000,800,800,800],text:'<b>P1 moves to a node with room</b> for its new limit.'}]});
if($('hot'))lanes('hot',{...table,label:'The same traffic with a limit per partition, then with a limit for the table',states:[
  {name:'Limit per partition',demand:[1000,100,100,100],limit:[800,800,800,800],text:'<b>200 refused,</b> while the table uses 1100 of the 3200 that its owner pays for.'},
  {name:'Limit per table (GAC)',demand:[1000,100,100,100],limit:[1000,1000,1000,1000],text:'<b>All 1300 allowed.</b> The table may use 3200 where it wants, up to the most that one partition can do: 1000 in this example.'}]});
if($('tenants-live'))lanes('tenants-live',{names:['X, machine 1','X, machine 2','Y, machine 1'],colour:['a','a','b'],unit:20,max:66,sink:'of 90',label:'Tenant X on two machines and tenant Y on one share a capacity of 90',states:[
  {name:'Per client, as in Doorman',demand:[60,60,60],limit:[30,30,30],text:'<b>Tenant X gets 60, tenant Y gets 30.</b> Three clients, and an equal share for each.'},
  {name:'Per tenant, as in sonnette',demand:[60,60,60],limit:[22,23,45],text:'<b>Tenant X gets 45, tenant Y gets 45.</b> The share of X is then split between its two machines.'}]});

if($('parts')){
  // Columns that grow to their new capacity, and split when it is more than a partition can do.
  const steps=[['3200 units',4,800,'<b>4 partitions of 800.</b> The table bought 3200 write units.'],['Raised to 3600',4,900,'<b>Still 4 partitions, now 900 each.</b> That is below the most that one partition can do.'],
    ['Raised to 6000',8,750,'<b>Each partition splits, and the 8 halves get 750 each.</b> 4 partitions would need 1500 each, more than one can do.']];
  const base=300,k=.15,x=(i,n)=>i*560/n,wide=n=>560/n-6;let since=0;
  const col=Array.from({length:8},()=>({x:0,w:0,h:0}));
  scene($('parts'),{h:330,every:5,keys:[],states:steps.map(s=>s[0]),label:'The capacity of a table, cut evenly between its partitions',
    art:col.map((_,i)=>B(0,0,0,0,'fa','c'+i)).join('')+col.map((_,i)=>T(0,base-14,'','w h m','v'+i)).join('')+P(`M0 ${base-1000*k}H560`,'bad')+T(560,base-1000*k-10,'the most that one partition can do: 1000','s e')+P(`M0 ${base}H560`),
    enter:()=>since=0,
    step:(s,dt)=>{since+=dt;let [,n,each,text]=steps[s.at];
      if(n===8&&since<1.6){n=4;each=1500;text='<b>1500 for each partition is too much.</b> They have to split.'}
      col.forEach((c,i)=>{const from=n===4?Math.floor(i/2):i,to={x:x(from,n)+(n===4&&i%2?wide(4)/2:0),w:n===4?wide(4)/2:wide(8),h:each*k},f=Math.min(1,dt*5);
        for(const key in to)c[key]+=(to[key]-c[key])*f;
        const r=s.q('c'+i);r.setAttribute('x',c.x);r.setAttribute('width',c.w+(n===4?.6:0));r.setAttribute('y',base-c.h);r.setAttribute('height',c.h);r.style.fill=c.h>1010*k?'var(--bad)':'';
        const v=s.q('v'+i);v.setAttribute('x',n===4?c.x+c.w:c.x+c.w/2);s.put('v'+i,n===4&&i%2?'':Math.round(c.h/k/10)*10)});
      s.say(text)}})}

if($('burst')){
  // ATC 2022, 4.1.1. One dot is one request. The rates and the sizes of the buckets are our example.
  const share=4,save=16,spare=14;let own,saved,node,clock,o={};
  const level=(x,y,k)=>B(x+12,y+44,136,12,'zn')+B(x+12,y+44,0,12,'fa',k);
  scene($('burst'),{h:350,every:10,warm:60,states:['Quiet','Short peak','Long peak','Busy neighbours'],label:'A request takes a token from the allocated bucket, or from the burst bucket and the node bucket together',keys:[['ok','request'],['no','throttled']],
    art:T(88,22,'Requests','s m')+B(8,70,160,92)+T(88,98,'Allocated','h m')+level(8,70,'own')+T(88,148,'4 per second','s m')
      +B(8,222,160,92)+T(88,250,'Burst','h m')+level(8,222,'saved')+T(88,300,'saved, up to 300 s','s m')
      +B(236,222,160,92)+T(316,250,'Node','h m')+level(236,222,'node')+T(316,300,'spare on the node','s m')
      +`<rect class="fc" x="456" y="70" width="104" height="92"/>`+T(508,122,'Admitted','w h m')
      +P('M168 116H456M88 162V222M168 268H236M396 268H508V162'),
    enter:s=>{clock=0;own=2;saved=save;node=s.at===3?0:spare},
    step:(s,dt)=>{clock+=dt;const peak=s.at===1?clock%7<2.5:s.at>1;
      node=Math.max(0,Math.min(spare,node+dt*(s.at===3?0:14-4)));
      own+=share*dt;if(own>2){saved=Math.min(save,saved+own-2);own=2}
      every(o,peak?9:2,dt,()=>s.go([[88,30],[88,70]],'fa',.4,()=>{
        if(own>=1){own--;node=Math.max(0,node-1);s.go([[168,116],[456,116]],'fa',.9)}
        else s.go([[88,162],[88,222]],'fa',.4,()=>{
          if(saved>=1&&node>=1){saved--;node--;s.go([[168,268],[236,268],[396,268],[508,268],[508,162]],'fa',1.3)}else s.no(88,320,-20,24)})}));
      s.size('own',own/2*136);s.size('saved',saved/save*136);s.size('node',node/spare*136);
      s.say(['<b>The partition uses less than its share.</b> What it does not use fills the burst bucket.',
        '<b>A short peak passes.</b> The requests over the share take tokens from the burst bucket and from the node.',
        saved>=1?'<b>The peak goes on, and the burst bucket empties.</b>':'<b>The burst bucket is empty.</b> Requests over the share are throttled.',
        '<b>The other partitions of the node leave nothing spare.</b> The burst bucket is full, and cannot be used.'][s.at])}})}

if($('disk')){
  // SOSP 2007, 6.5, before the feedback loop: both kinds of work wait for the same disk.
  const speed=9;let queue=[],u={},b={},d={};
  scene($('disk'),{h:300,every:9,states:['Only users','Users and background tasks'],label:'Requests of users and background tasks wait for the same disk',keys:[['ok','get and put of users'],['b','background work']],
    art:B(0,40,130,70,'fa')+T(65,70,'Users','w h m')+T(65,94,'get, put','w m')+B(0,170,130,70,'fb')+T(65,200,'Background','w h m')+T(65,224,'sync, handoff','w m')
      +T(300,84,'Queue','s m')+B(186,96,228,88,'zn')+`<g data-k="line"></g><rect style="fill:var(--box)" x="446" y="96" width="114" height="88"/>`+T(503,136,'Disk','w h m')+T(503,160,'limited time','w m')+T(300,214,'','h m','wait'),
    step:(s,dt)=>{
      every(u,6,dt,()=>s.go([[130,75],[186,124]],'fa',.5,()=>queue.push('fa')));
      if(s.at&&queue.length<30)every(b,6,dt,()=>s.go([[130,205],[186,156]],'fb',.5,()=>queue.push('fb')));
      every(d,speed,dt,()=>{const c=queue.shift();if(c)s.go([[414,140],[446,140]],c,.25)});
      s.q('line').innerHTML=queue.slice(0,30).map((c,i)=>`<circle class="${c}" r="6" cx="${400-Math.floor(i/3)*22}" cy="${116+i%3*24}"/>`).join('');
      const n=queue.length;s.put('wait',n<4?'Almost no wait':n<16?'Users wait':'Users wait a long time');
      s.say(s.at?'<b>Both kinds of work wait in the same queue.</b> The disk cannot do all of it, so users wait behind the background work.':'<b>The disk is fast enough for the users.</b> It even has time left, which background work could use.')}})}

if($('loop-live')){
  // SOSP 2007, 6.5. The paper does not give the rule of the controller: one slice at a time is ours.
  const slots=12,points=110;let t=0,slices=8,latency=35,sample=0,past=[],o={},bg={};
  const box=(x,y,name,sub,k,cls)=>B(x,y,200,76,cls)+T(x+100,y+26,name,(cls?'w ':'')+'h m')+T(x+100,y+46,sub,(cls?'w ':'s ')+'m')+T(x+100,y+67,'',(cls?'w ':'')+'m',k);
  scene($('loop-live'),{h:460,every:12,warm:260,states:['Users come and go','Many users','Few users'],keys:[['ask','what the loop measures and decides']],label:'The latency of users is measured and compared with 50 ms, and sets how many time slices background tasks get',
    art:box(0,8,'Users','get and put','load','fa')+box(360,8,'Monitor','last 60 s, p99 of reads','p99')+box(360,150,'Controller','compare with 50 ms','decide')+box(0,150,'Background','time slices','slices','fb')
      +P('M200 46H360M460 84V150M360 188H200M100 150V84','lm')
      +Array.from({length:slots},(_,i)=>B(i*47,248,41,18,'zn','s'+i)).join('')+T(0,298,'Read latency, and the threshold of 50 ms','s')
      +P('M0 452H560','ln')+P('M0 372H560','bad')+'<path class="lm" data-k="curve"/>',
    step:(s,dt)=>{t+=dt;sample+=dt;
      const load=[.5+.5*Math.sin(t/3.2),.95,.1][s.at];
      latency+=(14+34*load+3.2*slices-latency)*Math.min(1,dt*2.2);
      if(sample>.08){sample=0;past.push(latency+1.5*Math.sin(t*9));if(past.length>points)past.shift()}
      every(o,1.2,dt,()=>s.go([[200,46],[360,46]],'',.4,()=>s.go([[460,84],[460,150]],'',.2,()=>{const less=latency>50;
        s.go([[360,188],[200,188]],'',.4,()=>{slices=Math.max(0,Math.min(slots,slices+(less?-1:1)))},{ask:1})},{ask:1}),{ask:1}));
      s.put('load',`${Math.round(load*100)} % busy`);s.put('p99',`${Math.round(latency)} ms`);s.put('decide',latency>50?'too slow: one less':'fast: one more');s.put('slices',`${slices} of ${slots}`);
      for(let i=0;i<slots;i++)s.q('s'+i).style.fill=i<slices?'var(--b)':'';
      s.q('curve').setAttribute('d',past.map((v,i)=>(i?'L':'M')+(i/(points-1)*560).toFixed(1)+' '+(452-v*1.6).toFixed(1)).join(''));
      s.say(latency>50?'<b>Reads are slow.</b> Background work gives slices back.':slices===slots?'<b>Reads are fast.</b> Background work has all the slices.':'<b>Reads are fast.</b> Background work may take more.')}})}

if($('gac-live')){
  // ATC 2022, 4.2. The paper does not say how the share of a router is computed: this uses max-min fairness.
  const all=10,period=3,y=[122,222,322],demands=[[3,3,3],[7,1,1],[9,5,2]];
  const r=y.map((_,i)=>({tokens:6,ask:.5+i}));const known=[3,3,3];
  scene($('gac-live'),{h:376,every:10,warm:100,states:['Even traffic','Router 1 gets most','Too much for the table'],keys:[...usual,['ask','asks for tokens'],['lease','gets tokens']],label:'Three request routers admit requests with local tokens, and ask GAC for more every few seconds',
    art:`<rect class="fa" x="110" y="8" width="270" height="58"/>`+T(245,33,'GAC','w h m')+T(245,55,'10 per second for the table','w m')
      +T(0,92,'Requests','s')+y.map((y,i)=>P(`M290 ${y+18}H326V66`,'lm')+B(130,y-36,160,72)+T(210,y-12,'Router '+(i+1),'h m')+B(142,y-2,136,12,'zn')+B(142,y-2,0,12,'fa','k'+i)+T(210,y+28,'','s m','t'+i)).join('')
      +`<rect style="fill:var(--box)" x="446" y="86" width="114" height="272"/>`+T(503,216,'Storage','w h m')+T(503,240,'nodes','w h m'),
    step:(s,dt)=>{const demand=demands[s.at];
      r.forEach((o,i)=>{
        every(o,demand[i],dt,()=>s.go([[0,y[i]-14],[130,y[i]-14]],'fa',.8,()=>{o.used=(o.used??0)+1;take(o)?s.go([[290,y[i]-14],[446,y[i]-14]],'fa',.8):s.no(120,y[i]-10,-26,36)}));
        if((o.ask-=dt)<0){o.ask=period;s.go([[290,y[i]+18],[326,y[i]+18],[326,66]],'',.5,()=>{
          known[i]=demand[i];const share=fair(all,known)[i];
          s.go([[326,66],[326,y[i]+18],[290,y[i]+18]],'',.5,()=>o.tokens=share*period+1,{ask:2})},{ask:1})}
        s.size('k'+i,Math.min(1,o.tokens/21)*136);s.put('t'+i,`${Math.max(0,Math.floor(o.tokens))} tokens`)});
      s.say(['<b>Each router spends its own tokens,</b> and asks for more every few seconds. No request waits for GAC.',
        '<b>GAC sees that router 1 needs more, and gives it more.</b> The table is under its limit, so nothing is refused.',
        '<b>16 per second arrive, and the table bought 10.</b> Routers 1 and 2 run out of tokens before they get new ones.'][s.at])}})}

if($('water')){
  const el=$('water'),px=2.9;
  el.innerHTML='<div class="row"></div><div class="water">'+names.map((n,i)=>`<div style="--k:var(--${colours[i]})"></div>`).join('')+'</div><p aria-live="polite"></p>';
  const columns=[...el.querySelectorAll('.water div')],say=el.querySelector('p');
  const steps=[[[40,40,10],1,'<b>120 for three: 40 each.</b> C wants less than 40. It gets its 10 and leaves the rest.'],
    [[55,50,10],2,'<b>110 for two: 55 each.</b> B wants less than 55. It gets its 50.'],
    [[60,50,10],3,'<b>60 for one.</b> A gets all that is left. The sum is 120: nothing is lost.']];
  choose(el,['Step 1','Step 2','Step 3'],s=>{const [h,served,text]=steps[s];say.innerHTML=text;
    columns.forEach((c,i)=>{const done=i>=3-served;c.className=done?'':'wait';c.style.height=h[i]*px+'px';c.textContent=names[i]+(done?' '+h[i]:' ?')})},3500)}

if($('demo')){
  // Requests of three tenants on three machines. The quota is what sonnette does today: FairShare between the
  // tenants, then between the machines of each, and a token bucket. The busy machine is planned, not built:
  // docs/design/machine-limit.md, with a usage report every 3 s.
  const el=$('demo'),capacity=10,signal=80,limit=95,margin=5,period=3,window=5;
  const demand=[8,3,2],extra=[0,0,0];              // requests per second, and % of machine used by other work
  const ty=[80,200,320],my=ty,tx=92,mx=214,mr=354,sx=470;
  const cell=v=>`<td class="n">${v}</td>`;
  el.innerHTML='<div class="row"><button id="d-play"></button><button id="d-more">Tenant A sends more</button><button id="d-busy">Machine 2 gets busy (planned)</button></div>'
    +'<svg viewBox="0 0 576 372" style="display:block;width:100%;max-width:680px;height:auto;margin:auto" role="img" aria-label="Requests go from three tenants to three machines. Each machine allows them or refuses them">'
    +'<text class="s m" x="46" y="24">Tenants</text><text class="s m" x="284" y="24">Machines, with sonnette</text><text class="s m" x="516" y="24">Your service</text>'
    +names.map((n,i)=>`<rect class="f${colours[i]}" x="0" y="${ty[i]-28}" width="${tx}" height="56"/><text class="w h m" x="46" y="${ty[i]+6}">${n}</text>`).join('')
    +my.map((y,i)=>`<rect class="bx" x="${mx}" y="${y-42}" width="${mr-mx}" height="84"/><text class="h m" x="284" y="${y-18}">Machine ${i+1}</text><rect class="zn" x="${mx+12}" y="${y-6}" width="116" height="14"/><rect id="d-u${i}" x="${mx+12}" y="${y-6}" height="14"/><path class="ln" d="M${mx+12+116*signal/100} ${y-9}v20"/><path class="ln" style="stroke:var(--bad)" d="M${mx+12+116*limit/100} ${y-9}v20"/><text class="s m" id="d-t${i}" x="284" y="${y+31}"></text>`).join('')
    +`<rect style="fill:var(--box)" x="${sx}" y="52" width="92" height="296"/><text class="w h m" x="516" y="206">Work</text><g id="d-dots"></g></svg>`
    +'<p style="margin:10px 0 6px"><svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true"><circle class="fa" cx="7" cy="7" r="6"/></svg> allowed &nbsp; <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true"><path class="d-x" d="M2 2L12 12M12 2L2 12"/></svg> tenant over its quota &nbsp; <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true"><rect class="d-q" x="2" y="2" width="10" height="10"/></svg> machine busy (planned)</p>'
    +'<p id="d-say" style="min-height:3.2em"></p>'
    +'<div class="tbl"><table><thead><tr><th>Per second</th><th class="n">Sent</th><th class="n">Quota</th><th class="n">Allowed</th><th class="n">Refused</th></tr></thead><tbody></tbody></table></div>';
  const body=el.querySelector('tbody'),layer=$('d-dots');
  const cells=names.map(()=>my.map(()=>({tokens:2})));
  const machines=my.map(()=>({rate:0,use:20,budget:null,signal:false,due:period,admitted:0,asked:[0,0,0],caps:null}));
  const report=m=>{
    const was=m.budget!==null;
    if(m.use>=limit)m.budget=was?m.budget/2:m.admitted/period/2;else if(m.use<limit-margin)m.budget=null;
    m.signal=m.use>=signal||m.signal&&(was||m.use>=signal-margin);
    // The cap of a tenant is its fair share if it wanted everything, and the others what they asked for.
    const asked=m.asked.map(n=>n/period);
    m.caps=m.budget===null?null:asked.map((_,i)=>({rate:fair(m.budget,asked.map((a,j)=>i===j?1e9:a))[i],tokens:was?m.caps[i].tokens:0}));
    m.admitted=0;m.asked=[0,0,0]};
  const next=[.1,.2,.3],turn=[0,1,2];
  let t=0,dots=[],past=[],quota=[0,0,0],lease=0,seen=0;
  const step=dt=>{t+=dt;
    if(t>=lease){lease=t+2;quota=fair(capacity,demand)}         // the leases are renewed
    cells.forEach((row,i)=>row.forEach(c=>c.tokens=Math.min(2,c.tokens+dt*quota[i]/3)));
    machines.forEach((m,i)=>{m.rate*=Math.exp(-dt);m.use+=(Math.min(100,20+extra[i]+m.rate*12)-m.use)*Math.min(1,dt*5);
      m.caps?.forEach(c=>c.tokens=Math.min(Math.max(1,c.rate),c.tokens+dt*c.rate));if((m.due-=dt)<=0){m.due+=period;report(m)}});
    demand.forEach((d,i)=>{next[i]-=dt;if(next[i]<=0){next[i]+=1/d;const m=turn[i]++%3;dots.push({i,m,at:0,state:'sent'})}});
    for(const d of dots){d.at+=dt;
      if(d.state==='sent'&&d.at>=.8){d.at=0;const c=cells[d.i][d.m],m=machines[d.m];
        // The quota is asked first, and tokens are taken only when both agree.
        const cap=m.caps?.[d.i];d.state=c.tokens<1?'quota':cap&&cap.tokens<1?'busy':'ok';
        if(d.state!=='quota')m.asked[d.i]++;
        if(d.state==='ok'){c.tokens--;if(cap)cap.tokens--;m.rate++;m.admitted++}
        past.push([t,d.i,d.state])}}
    dots=dots.filter(d=>d.at<(d.state==='sent'?9:.9));past=past.filter(p=>p[0]>t-window);
    draw(dt)};
  const draw=dt=>{
    layer.innerHTML=dots.map(d=>{const y0=ty[d.i],y1=my[d.m],f=d.state==='sent'?d.at/.8:d.at/.9;
      if(d.state==='sent')return `<circle class="f${colours[d.i]}" r="6" cx="${(tx+(mx-tx)*f).toFixed(1)}" cy="${(y0+(y1-y0)*f).toFixed(1)}"/>`;
      if(d.state==='ok')return `<circle class="f${colours[d.i]}" r="6" cx="${(mr+(sx-mr)*f).toFixed(1)}" cy="${y1}"/>`;
      const x=(mx-10-26*f).toFixed(1),y=(y1+48*f).toFixed(1);
      return d.state==='quota'?`<path class="d-x" opacity="${1-f*f}" d="M${x} ${y}m-6 -6l12 12m0 -12l-12 12"/>`:`<rect class="d-q" opacity="${1-f*f}" x="${x-6}" y="${y-6}" width="12" height="12"/>`}).join('');
    machines.forEach((m,i)=>{const b=$('d-u'+i),u=Math.round(m.use);b.setAttribute('width',m.use*1.16);
      b.style.fill=m.caps?'var(--bad)':m.use>=signal?'var(--b)':'var(--c)';
      $('d-t'+i).textContent=m.caps?`${u} %, limited`:`${u} % used`});
    seen-=dt;if(seen>0)return;seen=.4;                // the numbers change slowly enough to be read
    const count=(i,s)=>past.filter(p=>p[1]===i&&p[2]===s).length/Math.min(window,Math.max(t,1));
    body.innerHTML=names.map((n,i)=>`<tr><td>Tenant ${n}</td>${cell(demand[i])}${cell(fmt(quota[i]))}${cell(fmt(count(i,'ok')))}${cell(fmt(count(i,'quota')+count(i,'busy')))}</tr>`).join('');
    const hot=machines[1];
    $('d-say').innerHTML=hot.caps?'<b>Machine 2 is at its limit.</b> It admits half of what it did, shared fairly between the tenants. If it stays full, it halves again.'
      :hot.signal?'<b>Machine 2 tells the balancer to move work,</b> because it passed 80 %. It allows requests until it is at 95 %.'
      :sum(demand)>capacity?'<b>The tenants send more than 10 per second.</b> A is over its quota. B and C get all that they want.'
      :'<b>Everything fits.</b> Every request is allowed.'};
  const more=on=>{demand[0]=on?8:4;$('d-more').setAttribute('aria-pressed',on)};
  const busy=on=>{extra[1]=on?45:0;$('d-busy').setAttribute('aria-pressed',on)};
  let alone=true;                                   // machine 2 gets busy by itself until a button is pressed
  $('d-more').onclick=()=>{alone=false;more(demand[0]<8);seen=0};
  $('d-busy').onclick=()=>{alone=false;busy(!extra[1]);seen=0};
  more(true);busy(false);
  for(let i=0;i<160;i++)step(.05);
  run(el,$('d-play'),dt=>{if(alone)busy((t-8)%20>8);step(dt)})}

if($('algs')){
  const algorithms=[['None',(c,w)=>w],['Static',(c,w)=>w.map(x=>Math.min(x,c))],['ProportionalShare',proportional],['FairShare',fair]];
  const ids=['cap','w0','w1','w2'];
  $('sl').innerHTML=[['Capacity','cap',300,120],...names.map((n,i)=>[n+' wants','w'+i,1000,[1000,50,10][i]])]
    .map(([l,id,max,v],i)=>`<label style="--k:var(--${i?colours[i-1]:'ink'})"><span>${l}</span><input type="range" id="${id}" min="${i?0:10}" max="${max}" step="${i?5:10}" value="${v}"><output id="${id}o" for="${id}"></output></label>`).join('');
  $('algs').innerHTML=algorithms.map(([n])=>`<div class="alg"><header><b>${n}</b><span></span></header><div class="track">${colours.map(c=>`<i style="--k:var(--${c})"></i>`).join('')}<u style="left:62.5%"></u></div></div>`).join('')+'<p class="note" style="margin-top:14px">The vertical line is the capacity.</p>';
  const rows=[...document.querySelectorAll('.alg')];
  const draw=()=>{
    const [cap,...wants]=ids.map(id=>+$(id).value);ids.forEach(id=>$(id+'o').textContent=$(id).value);
    rows.forEach((row,k)=>{const got=algorithms[k][1](cap,wants),total=sum(got),over=total>cap+1e-6,say=row.querySelector('span');
      say.className=over?'over':'';say.textContent=got.map((g,i)=>names[i]+' '+fmt(g)).join(', ')+`. Total ${fmt(total)}${over?', too much':''}`;
      let left=0;[...row.querySelectorAll('i')].forEach((b,i)=>{const p=got[i]/cap*62.5;b.style.left=left+'%';b.style.width=p+'%';b.style.paddingLeft=p>5?'':0;b.textContent=p>5?names[i]:'';left+=p})})};
  // The three examples follow each other until somebody touches the controls.
  const examples=[['p1',[120,1000,50,10]],['p2',[120,60,40,10]],['p3',[120,400,300,200]]];let at=0,timer=0;
  const show=i=>{at=i;ids.forEach((k,j)=>$(k).value=examples[i][1][j]);examples.forEach(([id],j)=>$(id).setAttribute('aria-pressed',i===j));draw()};
  const seen=new IntersectionObserver(e=>{clearInterval(timer);if(e[0].isIntersecting&&!still)timer=setInterval(()=>show((at+1)%3),4000)});
  const stop=()=>{seen.disconnect();clearInterval(timer);examples.forEach(([id])=>$(id).setAttribute('aria-pressed',false))};
  examples.forEach(([id],i)=>$(id).onclick=()=>{stop();show(i)});
  $('sl').oninput=()=>{stop();draw()};show(0);seen.observe($('algs'))}

// Doorman's protocol, with sonnette's exact FairShare: docs/design/lease-protocol.md and failover.md.
// A server on the left lends a capacity to clients, which use it on the resource on the right.
const loans=(id,{capacity,wants,unit=20,speed=8,states,controls,say,begin,script=[],end=Infinity,mode,safe,give,strip,label,asks,labels})=>{
  const L=60,R=16,n=wants.length,one=n===1,y=wants.map((_,i)=>84+i*104),bottom=y[n-1]+52,h=bottom+(strip?62:8),cx=one?270:230,bar=136;
  let t,up,book,learnUntil,todo,clients,scn;
  const start=learning=>{up=true;book=new Map();learnUntil=learning?t+L:-1};
  const reset=s=>{scn=s;t=0;start(false);clients=wants.map((w,i)=>({wants:w,rate:null,end:-1,next:i*5,failed:0,on:true,n:0}));todo=[...script];begin?.(sim);s.clear()};
  const lend=(i,rate)=>{Object.assign(clients[i],{rate,end:t+L,next:t+R+i*4});book.set(i,{wants:wants[i],rate,end:t+L})};
  const sim={get t(){return t},get up(){return up},get learning(){return Math.max(0,learnUntil-t)},get clients(){return clients},get at(){return scn?.at??0},
    stop:()=>{up=false;book=new Map()},start,lend,used:i=>used(i),total:()=>sum(clients.map((_,i)=>used(i)))};
  const used=i=>{const c=clients[i];return !c.on?0:c.rate??({Safe:Math.min(c.wants,safe??capacity/n),Pessimistic:0,Optimistic:c.wants})[mode(sim)]};
  const grant=(i,has)=>{
    for(const [k,b] of book)if(b.end<t)book.delete(k);
    book.set(i,{wants:wants[i],rate:book.get(i)?.rate??0,end:t+L});
    let rate;
    if(give)rate=give(clients[i].n++);
    else if(t<=learnUntil)rate=has??0;
    else{const keys=[...book.keys()].sort(),shares=fair(capacity,keys.map(k=>book.get(k).wants));
      rate=Math.min(shares[keys.indexOf(i)],Math.max(0,capacity-sum(keys.filter(k=>k!==i).map(k=>book.get(k).rate))))}
    book.get(i).rate=rate;return rate};
  const ask=(s,i)=>{const c=clients[i],has=c.rate;c.busy=true;
    if(one)s.put('m0',`wants ${c.wants}, has ${fmt(has??0)}`);
    s.go([[cx,y[i]-12],[130,y[i]-12]],'',.5,()=>{
      if(c!==clients[i])return;
      if(!up){c.busy=false;c.next=t+Math.min(60,1.3**c.failed++);s.no(142,y[i]-12,10,-30);return}
      const rate=grant(i,has);if(one)s.put('m1',`${fmt(rate)} for 60 s`);
      s.go([[130,y[i]+14],[cx,y[i]+14]],'',.5,()=>{if(c!==clients[i])return;c.busy=false;if(c.on)Object.assign(c,{rate,end:t+L,next:asks?asks[i][++c.n]??Infinity:t+R,failed:0})},{ask:2})},{ask:1})};
  scn=scene($(id),{h,label,states,controls,every:0,keys:[...usual,['ask','asks'],['lease','gets a lease']],
    art:T(65,24,'Server','s m')+T(cx+80,24,one?'Client':'Clients','s m')+T(505,24,'Resource','s m')
      +B(0,32,130,bottom-32,'bx','server')+T(65,58,'','h m','up')
      +y.map((y,i)=>T(65,y+(one?6:10),'','m','b'+i)+P(`M130 ${y-12}H${cx}M130 ${y+14}H${cx}`,'lm faint')+(one?T(200,y-24,'','s m','m0')+T(200,y+36,'','s m','m1'):'')
        +B(cx,y-42,160,84,'bx','c'+i)+T(cx+80,y-18,'','h m','n'+i)+B(cx+12,y-6,bar,12,'zn')+B(cx+12,y-6,0,12,'f'+colours[i],'l'+i)+T(cx+80,y+29,'','s m','t'+i)).join('')
      +tank(460,32,90,bottom-58,'fill')+T(505,bottom-6,'','h m','sum')
      +(strip?strip.map(([a,b,text,cls])=>B(a/end*560,bottom+20,(b-a)/end*560-2,28,cls)+T((a+b)/2/end*560,bottom+40,text,'w h m small')).join('')+`<path class="ln thick" data-k="now"/>`:''),
    enter:reset,
    step:(s,dt)=>{t+=dt*(speed.call?speed(t):speed);if(t>end)s.next();
      while(todo.length&&t>=todo[0][0])todo.shift()[1](sim);
      clients.forEach((c,i)=>{const now=used(i);
        if(c.rate!==null&&t>c.end)c.rate=null;
        if(c.on&&!c.busy&&t>=c.next)ask(s,i);
        bucket(c,now/unit,dt);
        if(c.on)every(c,c.wants/unit,dt,()=>take(c)?s.go([[cx+160,y[i]],[460,y[i]]],'f'+colours[i],.6):s.no(cx+168,y[i]+20,8,34));
        s.q('c'+i).style.opacity=c.on?1:.4;s.put('n'+i,(labels?.[i]??'Client '+names[i])+(c.on?`: ${fmt(now)}`:''));
        s.size('l'+i,c.on&&c.rate!==null?Math.max(0,c.end-t)/L*bar:0);
        s.put('t'+i,!c.on?(c.end>0?'crashed':'not started'):c.rate===null?'no lease':`${Math.max(0,Math.ceil(c.end-t))} s left`);
        const b=book.get(i);s.put('b'+i,!up?'':b&&b.end>t?`lent ${fmt(b.rate)}`:'nothing lent')});
      const all=sim.total();s.fill('fill',all/capacity,32,bottom-58);s.put('sum',`${fmt(all)} of ${capacity}`);
      s.q('server').style.stroke=up?'':'var(--bad)';s.put('up',!up?'Down':t<=learnUntil?'Learning':one?'':'Running');
      if(strip)s.q('now').setAttribute('d',`M${Math.min(t/end,1)*560} ${bottom+14}v40`);
      s.say(say(sim))}});
  return {sim,scn}};

if($('sequence'))loans('sequence',{labels:['Client'],capacity:100,wants:[60],unit:10,speed:6,mode:()=>'Pessimistic',give:n=>n?55:40,end:108,states:['The client renews','The client crashes'],label:'A client asks a server for a rate, and gets a lease with an end',
  script:[[30,s=>{if(s.at)Object.assign(s.clients[0],{on:false,rate:null})}]],
  say:s=>!s.clients[0].on?(s.t<s.clients[0].end?`<b>The client crashed.</b> The server keeps its 55 for ${Math.ceil(s.clients[0].end-s.t)} s more.`:'<b>The lease ended.</b> The server can lend the 55 to others. The client gave them back by doing nothing.')
    :s.clients[0].rate===null?'<b>The client asks for 60.</b> It has nothing yet, so it admits nothing.':`<b>The client admits ${fmt(s.clients[0].rate)} per second by itself.</b> It asks again after 16 s, long before the end of its lease.`});

if($('silent-live'))loans('silent-live',{labels:['Client'],capacity:100,wants:[60],unit:10,safe:20,mode:s=>['Pessimistic','Optimistic','Safe'][s.at],give:()=>40,end:100,states:['Pessimistic','Optimistic','Safe capacity'],label:'The server stops answering. The client keeps its lease until it ends, then uses its fallback mode',
  begin:s=>s.lend(0,40),script:[[6,s=>s.stop()]],strip:[[0,60,'Lease valid','fa'],[60,100,'Fallback','fb']],
  say:s=>s.up?'<b>The server answers.</b> The client has a lease of 40 for 60 s.':s.clients[0].rate!==null?`<b>The server is silent.</b> The client tries again and again, and still uses its lease: ${Math.max(0,Math.ceil(s.clients[0].end-s.t))} s left.`
    :['<b>No lease: admit nothing.</b> The resource is safe, and the work stops.','<b>No lease: act as if all 60 were granted.</b> The work goes on, and nothing protects the resource.','<b>No lease: use the safe rate, 20 here,</b> which the server gave in advance.'][s.at]});

if($('learning-live'))loans('learning-live',{capacity:100,wants:[60,60,60],mode:()=>'Pessimistic',speed:t=>t>9&&t<28?2.5:9,end:125,states:['With learning mode','Without it'],labels:['A','B','C, new'],label:'A server restarts with no memory of its leases, with and without learning mode',
  begin:s=>{s.lend(0,50);s.lend(1,50);Object.assign(s.clients[2],{on:false,next:12.5})},strip:[[0,4,'','fa'],[4,12,'','tr'],[12,72,'one lease length','fb'],[72,125,'after it','fa']],
  script:[[4,s=>{s.stop();s.clients[2].on=true}],[12,s=>s.start(!s.at)]],
  say:s=>!s.up?'<b>The server crashed,</b> and its memory is lost. A and B still use their leases. C just started.'
    :s.t<12?'<b>A and B hold 50 each.</b> The whole capacity is lent.'
    :s.learning?`<b>Learning mode, ${Math.ceil(s.learning)} s left.</b> A and B say that they have 50, and get 50 back. C has nothing, and gets 0.`
    :s.total()>101?'<b>Too much is lent.</b> C asked first, and the new server did not know about the leases of A and B.'
    :s.at?s.clients[2].rate===null?'<b>The new server knows no lease,</b> and answers at once. C asks first.':'<b>The total is right again,</b> only because A and B asked again and got less.':'<b>Every old lease is known or has ended.</b> The algorithm runs again, and C gets its share.'});

if($('settle-live')){
  const rows=[...document.querySelectorAll('#settle tbody tr')],times=[2,10,22,30,42];
  loans('settle-live',{capacity:100,wants:[100,100],speed:4,mode:()=>'Pessimistic',end:60,labels:['c1','c2'],label:'Two clients that both want 100 reach 50 each, in three rounds',
    asks:[[2,30],[10,22,42]],begin:s=>{s.clients[0].next=2;s.clients[1].next=10},
    say:s=>{const k=times.filter(x=>s.t>=x+2).length-1;rows.forEach((r,i)=>r.classList.toggle('now',i===k));
      return ['<b>Round 1.</b> c1 is alone, and gets everything.','<b>Round 1.</b> c2 asks. Its share is 50, and nothing is free: it gets 0.','<b>Round 2.</b> c2 asks again. c1 still has 100.','<b>Round 2.</b> c1 asks, and its share is now 50. It gives 50 back.','<b>Round 3.</b> c2 asks, and 50 are free. Both have their share.'][k]??'<b>Two clients start.</b> Both want 100, and the capacity is 100.'}})}

if($('lease')){
  const mode=()=>$('l-mode')?.value.split(' ')[0]??'Safe';
  const {sim}=loans('lease',{capacity:120,wants:[100,50,30],mode,label:'Three clients share a capacity of 120 with leases',
    begin:s=>[45,45,30].forEach((r,i)=>s.lend(i,r)),
    controls:'<button id="l-stop">Stop the server</button><button id="l-start">Start a new server</button><label>Without a lease: <select id="l-mode"><option>Safe capacity</option><option>Pessimistic</option><option>Optimistic</option></select></label>',
    say:s=>{$('l-stop').disabled=!s.up;$('l-start').disabled=s.up;
      return !s.up?(s.clients.every(c=>c.rate===null)?'<b>The server is down, and every lease has ended.</b> The clients use their fallback mode.':'<b>The server is down.</b> Clients keep their leases until they end.')
        :s.learning?`<b>Learning mode, ${Math.ceil(s.learning)} s left.</b> The server gives back what each client says it has. A client without a lease gets 0.`
        :'<b>The server runs FairShare.</b> Each client renews its lease long before it ends.'}});
  $('l-stop').onclick=()=>sim.stop();$('l-start').onclick=()=>sim.start(true)}

if($('tree-live')){
  // Each server is a client of the one above it, and asks twice as often as the servers below.
  const capacity=120,states=[[20,20,20,20],[100,20,20,20],[60,60,60,60]];
  const node=(name,x,y,w,cls,up,period)=>({name,x,y,w,cls,up,period,wants:0,rate:0,asked:new Map(),given:new Map(),next:Math.random()*period});
  const root=node('Root',200,8,160,'box',null,0);root.rate=capacity;
  const regions=[50,330].map((x,i)=>node('Region '+(i+1),x,118,180,'fa',root,1));
  const clusters=[0,142,284,426].map((x,i)=>node('Cluster '+(i+1),x,228,134,'fc',regions[i>>1],2));
  const nodes=[root,...regions,...clusters],mid=a=>a.x+a.w/2,o=clusters.map(()=>({}));
  scene($('tree-live'),{h:350,every:12,warm:240,states:['Everything fits','Cluster 1 wants more','All want more'],label:'Three levels of servers, each one asking the one above it for a lease',keys:[['ask','asks for what its clients want'],['lease','gets a lease'],['ok','request']],
    art:nodes.slice(1).map(a=>P(`M${mid(a)} ${a.y}L${mid(a.up)+(mid(a)-mid(a.up))*.3} ${a.up.y+62}`)).join('')
      +nodes.map((a,i)=>`<rect ${a.cls==='box'?'style="fill:var(--box)"':`class="${a.cls}"`} x="${a.x}" y="${a.y}" width="${a.w}" height="62"/>`+T(mid(a),a.y+26,a.name,'w h m')+T(mid(a),a.y+49,'','w m','v'+i)).join('')+T(280,344,'Clients','s m'),
    step:(s,dt)=>{
      clusters.forEach((c,i)=>{c.wants=states[s.at][i];every(o[i],Math.min(6,c.wants/20),dt,()=>s.go([[mid(c),330],[mid(c),290]],'fa',.5))});
      regions.forEach(r=>r.wants=sum([...r.asked.values()]));
      nodes.slice(1).forEach(a=>{if((a.next-=dt)>0)return;a.next=a.period;const p=a.up,line=[[mid(a),a.y],[mid(p)+(mid(a)-mid(p))*.3,p.y+62]],w=a.wants;
        s.go(line,'',.5,()=>{p.asked.set(a,w);const all=[...p.asked.keys()],share=fair(p.rate,all.map(k=>p.asked.get(k)))[all.indexOf(a)];
          const rate=Math.min(share,Math.max(0,p.rate-sum(all.filter(k=>k!==a).map(k=>p.given.get(k)??0))));p.given.set(a,rate);
          s.go([...line].reverse(),'',.5,()=>a.rate=rate,{ask:2})},{ask:1})});
      nodes.forEach((a,i)=>s.put('v'+i,i?`has ${fmt(a.rate)} of ${fmt(a.wants)}`:`lends ${fmt(sum([...root.given.values()]))} of ${capacity}`));
      s.say(['<b>Everybody gets what they want.</b> Each server asks the one above it for the sum of what its own clients want.',
        '<b>Cluster 1 wants 100.</b> Its region asks the root for more, and gets what is left: 80, of which 60 go to cluster 1.',
        '<b>All want 60, and the root has 120.</b> Each region gets 60, and each cluster 30.'][s.at])}})}
}
