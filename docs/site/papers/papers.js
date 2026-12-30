// The animations of the papers. Each block runs only on the page that has its element.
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
// Rows of bars: what is admitted, then what is refused, with the limit as a line.
const bars=(el,rows,max)=>{
  el.innerHTML='<div class="row"></div>'+rows.map(r=>`<div class="bar"><span>${r}</span><div class="track"><i></i><em></em><u></u></div></div>`).join('')+'<p aria-live="polite"></p>';
  const tracks=[...el.querySelectorAll('.track')],say=el.querySelector('p');
  return (demand,limits,text)=>{say.innerHTML=text;tracks.forEach((t,i)=>{
    const [ok,no,line]=t.children,got=Math.min(demand[i],limits[i]),lost=demand[i]-got;
    ok.style.width=got/max*100+'%';ok.textContent=got/max>.05?got:'';
    no.style.left=got/max*100+'%';no.style.width=lost/max*100+'%';no.style.visibility=lost?'':'hidden';no.textContent=lost?lost+' refused':'';
    line.style.left=`calc(${limits[i]/max*100}% - 3px)`})}};

if($('split')){
  const el=$('split'),show=bars(el,['Machine 1','Machine 2','Machine 3','Machine 4'],80),demand=[70,10,5,5];
  choose(el,['A fixed limit each','Limits that follow the demand'],i=>i
    ?show(demand,[75,12,7,6],'<b>90 admitted.</b> The limits still add up to 100. The vertical lines are the limits.')
    :show(demand,[25,25,25,25],'<b>45 admitted, 45 refused.</b> The vertical lines are the limits, 25 for each machine.'),4000)}

if($('hot')){
  const el=$('hot'),show=bars(el,['P1','P2','P3','P4'],1050),demand=[1000,100,100,100];
  choose(el,['Limit per partition','Limit per table (GAC)'],i=>i
    ?show(demand,[1000,1000,1000,1000],'<b>All 1300 admitted.</b> The table may use 3200 where it wants, up to the most that one partition can do: 1000 in this example.')
    :show(demand,[800,800,800,800],'<b>200 refused,</b> while the table uses 1100 of the 3200 that its owner pays for.'),4000)}

if($('water')){
  const el=$('water'),px=2.9;
  el.innerHTML='<div class="row"></div><div class="water">'+names.map((n,i)=>`<div style="--k:var(--${colours[i]})"></div>`).join('')+'</div><p aria-live="polite"></p>';
  const columns=[...el.querySelectorAll('.water div')],say=el.querySelector('p');
  const steps=[[[40,40,10],1,'<b>120 for three: 40 each.</b> C wants less than 40. It gets its 10 and leaves the rest.'],
    [[55,50,10],2,'<b>110 for two: 55 each.</b> B wants less than 55. It gets its 50.'],
    [[60,50,10],3,'<b>60 for one.</b> A gets all that is left. The sum is 120: nothing is lost.']];
  choose(el,['Step 1','Step 2','Step 3'],s=>{const [h,served,text]=steps[s];say.innerHTML=text;
    columns.forEach((c,i)=>{const done=i>=3-served;c.className=done?'':'wait';c.style.height=h[i]*px+'px';c.textContent=names[i]+(done?' '+h[i]:' ?')})},3500)}

if($('loop-live')){
  const el=$('loop-live'),slots=12,points=120;
  el.innerHTML='<div class="row"><button id="loop-play"></button><span class="note" id="loop-say"></span></div><svg viewBox="0 20 720 184" style="width:100%;height:auto;display:block" role="img" aria-label="Read latency over time against a threshold of 50 ms"><path class="ln" style="stroke:var(--line)" d="M0 200H720"/><path class="bad" d="M0 100H720"/><path class="lm" id="loop-line"/></svg><p class="note">The line is the 99th percentile of read latency. The dashed line is the threshold, 50 ms.</p><p style="margin:12px 0 6px">Slices for background tasks:</p><div id="loop-slots" style="display:flex;gap:4px">'+'<span style="flex:1;height:26px"></span>'.repeat(slots)+'</div>';
  let t=0,slices=10,latency=30,sample=0,decide=0;const past=[];
  const boxes=[...$('loop-slots').children];
  const load=()=>.5+.5*Math.sin(t/3.2);            // users: a slow wave
  const step=dt=>{t+=dt;sample+=dt;decide+=dt;
    latency+=(14+34*load()+3.2*slices-latency)*Math.min(1,dt*2.2);
    if(sample>.08){sample=0;past.push(latency+1.5*Math.sin(t*9));if(past.length>points)past.shift()}
    if(decide>.6){decide=0;slices=Math.max(0,Math.min(slots,slices+(latency>50?-1:1)))}
    draw()};
  const draw=()=>{
    $('loop-line').setAttribute('d',past.map((v,i)=>(i?'L':'M')+(i/(points-1)*720).toFixed(1)+' '+(200-v*2).toFixed(1)).join(''));
    boxes.forEach((b,i)=>b.style.background=i<slices?'var(--b)':'var(--line)');
    $('loop-say').textContent=(latency>50?'Reads are slow: background work gives slices back. ':'Reads are fast: background work may take more. ')+`Users: ${Math.round(load()*100)} % busy.`};
  for(let i=0;i<150;i++)step(.09);                  // starts with a full picture
  run(el,$('loop-play'),step)}

if($('gac-live')){
  const svg=$('gac-live'),full=160,period=3,rate=[34,17,8]; // pixels of tokens per second
  const levels=[...svg.querySelectorAll('rect.fa')],links=[...svg.querySelectorAll('path.lm')];
  const layer=svg.appendChild(document.createElementNS('http://www.w3.org/2000/svg','g'));
  const routers=[100,360,620].map((x,i)=>({x,left:rate[i]*period+12,due:.6+i*.9,send:0,flash:0}));
  const dots=[];
  const step=dt=>{
    routers.forEach((r,i)=>{r.left=Math.max(0,r.left-rate[i]*dt);r.send+=dt*rate[i]/14;r.due-=dt;r.flash-=dt;
      if(r.send>1&&r.left>0){r.send=0;dots.push({x:r.x-14+(dots.length*11)%28,y:272})}
      if(r.due<0){r.due=period;r.flash=.5;r.left=Math.min(full,rate[i]*period+12)}
      levels[i].setAttribute('width',r.left);levels[i].style.transition='width .2s';
      links[i].style.strokeWidth=r.flash>0?6:2});
    for(const d of dots)d.y+=dt*70;
    while(dots.length&&dots[0].y>346)dots.shift();
    layer.innerHTML=dots.map(d=>`<circle class="fa" cx="${d.x}" cy="${d.y.toFixed(1)}" r="5"/>`).join('')};
  run(svg,$('gac-play'),step)}

// FairShare and ProportionalShare of docs/design/algorithms.md, in exact numbers.
const fair=(cap,wants)=>{const out=[];let left=cap,n=wants.length;
  for(const i of wants.map((_,i)=>i).sort((i,j)=>wants[i]-wants[j])){out[i]=Math.min(wants[i],left/n);left-=out[i];n--}
  return out};
const proportional=(cap,wants)=>{const eq=cap/wants.length;if(sum(wants)<=cap)return wants;
  const sure=wants.map(w=>Math.min(w,eq)),extra=cap-sum(sure),need=sum(wants)-sum(sure);
  return wants.map((w,i)=>sure[i]+(w-sure[i])*extra/need)};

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
  [['p1',[120,1000,50,10]],['p2',[120,60,40,10]],['p3',[120,400,300,200]]].forEach(([id,v])=>$(id).onclick=()=>{ids.forEach((k,i)=>$(k).value=v[i]);draw()});
  $('sl').oninput=draw;draw()}

if($('lease')){
  // Doorman's protocol, with sonnette's exact FairShare: docs/design/lease-protocol.md and failover.md.
  const el=$('lease'),L=60,R=16,capacity=120,wants=[100,50,30],speed=8;
  el.innerHTML='<div class="row"><button id="l-play"></button><button id="l-stop">Stop the server</button><button id="l-start">Start a new server</button><label>Without a lease: <select id="l-mode"><option>Safe capacity</option><option>Pessimistic</option><option>Optimistic</option></select></label></div><p id="l-server" style="min-height:3.2em"></p>'
    +'<div class="quick">'+names.map((n,i)=>`<div class="bar" style="--k:var(--${colours[i]});margin-bottom:16px"><span>${n}<br><small class="note">wants ${wants[i]}</small></span><div><div class="track"><i></i></div><div class="track thin" title="Time left on the lease"><i></i></div><small class="note"></small></div></div>`).join('')
    +'<div class="bar"><span>Total</span><div class="track"><i style="--k:var(--box)"></i><u style="left:66.67%"></u></div></div></div><p class="note">Thick bars are the rate that a client uses. Thin bars are the time left on its lease. The vertical line is the capacity, 120.</p>';
  const rows=[...el.querySelectorAll('.bar')];
  let t,up,book,learnUntil;
  const clients=names.map(()=>({}));
  const start=learning=>{up=true;book=new Map();learnUntil=learning?t+L:t};
  const ask=(c,i)=>{
    if(!up){c.next=t+Math.min(60,1.3**c.failed++);c.say='no answer, tries again';return}
    for(const [k,b] of book)if(b.end<t)book.delete(k);
    book.set(i,{...book.get(i),wants:wants[i],rate:book.get(i)?.rate??0,end:t+L});
    let grant;
    if(t<=learnUntil)grant=c.rate??0;
    else{const keys=[...book.keys()].sort(),shares=fair(capacity,keys.map(k=>book.get(k).wants));
      const others=sum(keys.filter(k=>k!==i).map(k=>book.get(k).rate));
      grant=Math.min(shares[keys.indexOf(i)],Math.max(0,capacity-others))}
    book.get(i).rate=grant;Object.assign(c,{rate:grant,end:t+L,next:t+R,failed:0,say:'lease renewed'})};
  const fallback=i=>({'Safe capacity':Math.min(wants[i],capacity/3),Pessimistic:0,Optimistic:wants[i]})[$('l-mode').value];
  const step=dt=>{t+=dt*speed;
    clients.forEach((c,i)=>{if(c.rate!==null&&t>c.end){c.rate=null;c.say='lease ended'}if(t>=c.next)ask(c,i)});draw()};
  const draw=()=>{
    const used=clients.map((c,i)=>c.rate??fallback(i)),total=sum(used);
    clients.forEach((c,i)=>{const [rate,left]=rows[i].querySelectorAll('i');
      rate.style.width=used[i]/180*100+'%';rate.textContent=used[i]>=12?fmt(used[i]):'';rate.style.opacity=c.rate===null?.55:1;
      left.style.width=(c.rate===null?0:Math.max(0,c.end-t)/L*100)+'%';
      rows[i].querySelectorAll('small')[1].textContent=c.rate===null?`no lease, falls back to ${fmt(used[i])}`:`${fmt(used[i])} for ${Math.ceil(c.end-t)} s more${c.failed?', '+c.say:''}`});
    const bar=rows[3].querySelector('i');bar.style.width=total/180*100+'%';bar.textContent=fmt(total);bar.style.setProperty('--k',total>capacity+.01?'var(--bad)':'var(--box)');
    $('l-stop').disabled=!up;$('l-start').disabled=up;
    $('l-server').innerHTML=!up?'<b>The server is down.</b> Clients keep their leases until they end.'
      :t<=learnUntil?`<b>Learning mode, ${Math.ceil(learnUntil-t)} s left.</b> The server gives back what each client says it has. A client without a lease gets 0.`
      :'<b>The server runs FairShare.</b> Each client renews its lease long before it ends.'};
  t=0;clients.forEach((c,i)=>Object.assign(c,{rate:null,end:-1,next:i*5,failed:0,say:''}));start(false);
  $('l-stop').onclick=()=>{up=false;draw()};
  $('l-start').onclick=()=>{start(true);draw()};
  $('l-mode').onchange=draw;
  for(let i=0;i<500;i++)step(.02);                  // starts with the shares settled
  run(el,$('l-play'),step)}
}
