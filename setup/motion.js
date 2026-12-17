// v3 setup renderer. All positions share a 1600 × 900 design space.
function setupMotion(canvas,create,plate){
    'use strict';
    const c=canvas.getContext('2d',{alpha:false});
    const clamp=(x)=>Math.min(1,Math.max(0,x)),smooth=v=>{v=clamp(v);return v*v*(3-2*v);};
    const between=(v,a,b)=>smooth((v-a)/(b-a));
    const mix=(a,b,t)=>a+(b-a)*t;
    const vW=1600,vH=900;
    let density=1,backdrop='';
    // Pass just the blurred color field to Composition once, before any text
    // or controls are drawn. No screen content or desktop capture is used.
    function retainSky(){
        const snapshot=create(160,90),ctx=snapshot.getContext('2d');
        ctx.drawImage(canvas,0,0,160,90);
        const bytes=ctx.getImageData(0,0,160,90).data;
        let binary='';
        for(let i=0;i<bytes.length;i+=4096)binary+=String.fromCharCode(...bytes.subarray(i,i+4096));
        backdrop=btoa(binary);
    }
    function skyFrame(){return backdrop;}
    const BW=160,BH=90, cloud=create(BW,BH), bc=cloud.getContext('2d');
    bc.imageSmoothingQuality='high';
    bc.drawImage(plate,0,0,BW,BH);
    const ambient=bc.getImageData(0,0,BW,BH), src=ambient.data.slice();
    const cool='#d5ecff', black='#112131', white='#f9fbff';
    const stack='"Segoe UI Variable","Segoe UI",system-ui,sans-serif';
    const rects={name:[538,368,524,74],start:[405,372,227,63],win:[651,372,270,63],auto:[939,372,257,63],
        notify:[624,351,352,67],back:[610,693,149,70],go:[778,693,220,70],skip:[1353,37,192,61],
        finish:[662,693,276,70],pill:[475,515,650,124]};
    // A soft, slowly moving field over the dark art plate. Render the
    // broad shapes separately at low resolution, then sample at screen size.
    const xx=new Float32Array(BW),xy=new Float32Array(BW),xs=new Float32Array(BW);
    const veil=c.createRadialGradient(800,388,20,800,388,676);
    veil.addColorStop(0,'rgba(1,2,8,.42)');veil.addColorStop(.52,'rgba(2,3,10,.19)');veil.addColorStop(1,'rgba(1,3,8,0)');
    let reducedSkyReady=false;
    function sky(t,dx=0,dy=0,reduced=false){
        if(!reduced||!reducedSkyReady){
            const a=t*.235,b=t*.163;
            const colors=ambient.data;
            const bx=.18+.20*Math.sin(a-.8),by=.64+.25*Math.cos(a*.85+.6);
            const cx=.89-.18*Math.sin(b+.8),cy=.39+.23*Math.cos(a+.7);
            const fx=.55+.36*Math.cos(b+1.5),fy=.76+.19*Math.sin(a-.6);
            const qx=.28+.24*Math.cos(a*.76-.7),qy=.08+.2*Math.sin(a*.8);
            const sa=.61+.36*Math.sin(1.1*a-.5),sb=.75+.22*Math.cos(.78*a+.45);
            for(let i=0;i<BW;i++){
                const x=i/BW;
                xx[i]=.053*Math.cos(8*x-a*.8);
                xy[i]=.12*Math.cos(6.8*x+a*.93)+.031*Math.sin(13.2*x-b);
                xs[i]=.077*Math.sin(4*x-a);
            }
            let n=0;
            const baseX=7*Math.sin(b),baseY=6*Math.cos(a*.7);
            for(let j=0;j<BH;j++){
                const y=j/BH;
                const px=.097*Math.sin(6.4*y+b)+.035*Math.cos(12.3*y-a);
                const py=.061*Math.cos(4.9*y+b);
                const v0=.5+.5*Math.sin(7*y+a);
                for(let i=0;i<BW;i++){
                    const x=i/BW;
                    const u=x+px+v0*xx[i], v=y+xy[i]+py;
                    const v1=(u-bx)*3.7, v2=(v-by)*2.8;
                    const v3=(u-cx)*3.55, v4=(v-cy)*3.0;
                    const cold=sa*Math.exp(-1.3*(v1*v1+v2*v2));
                    const lilac=sb*Math.exp(-1.33*(v3*v3+v4*v4));
                    const haze=.68*Math.exp(-((u-fx)**2*8.2+(v+xs[i]-fy)**2*17));
                    const mist=.5*Math.exp(-((u-qx)**2*15+(y-qy+xs[i])**2*15));
                    const vignette=1-.58*((x-.50)**2+(y-.5)**2);
                    const still=.40*vignette;
                    const plateX=Math.min(BW-1.001,Math.max(0,i+baseX+px*30));
                    const plateY=Math.min(BH-1.001,Math.max(0,j+baseY+xy[i]*20));
                    const left=plateX|0,row=plateY|0,k=(row*BW+left)*4,k2=k+BW*4;
                    const fx2=plateX-left,fy2=plateY-row;
                    const ifx=1-fx2,ify=1-fy2,w00=ifx*ify,w10=fx2*ify,w01=ifx*fy2,w11=fx2*fy2;
                    const r0=src[k]*w00+src[k+4]*w10+src[k2]*w01+src[k2+4]*w11;
                    const g0=src[k+1]*w00+src[k+5]*w10+src[k2+1]*w01+src[k2+5]*w11;
                    const b0=src[k+2]*w00+src[k+6]*w10+src[k2+2]*w01+src[k2+6]*w11;
                    colors[n]=(3+cold*27+lilac*48+haze*19+mist*14)*vignette+r0*still;
                    colors[n+1]=(5+cold*61+lilac*35+haze*36+mist*25)*vignette+g0*still;
                    colors[n+2]=(10+cold*95+lilac*87+haze*73+mist*54)*vignette+b0*still;
                    colors[n+3]=255;
                    n+=4;
                }
            }
            bc.putImageData(ambient,0,0);
            reducedSkyReady=reduced;
        }
        c.imageSmoothingEnabled=true;c.imageSmoothingQuality='high';
        c.drawImage(cloud,-dx,-dy,vW+dx*2,vH+dy*2);
        c.fillStyle=veil;c.fillRect(-dx,-dy,vW+dx*2,vH+dy*2);
    }
    function layer(alpha,dy,fn,dx=0){
        if(alpha<.001)return;
        c.save();c.globalAlpha*=clamp(alpha);c.translate(dx,dy);fn();c.restore();
    }
    function round(x,y,w,h,r,color,stroke,thick=1){
        c.beginPath();c.roundRect(x,y,w,h,Math.min(w/2,h/2,r));
        if(color){c.fillStyle=color;c.fill();}
        if(stroke){c.strokeStyle=stroke;c.lineWidth=thick;c.stroke();}
    }
    function font(size,weight){
        c.font=weight+' '+size+'px '+stack;
        if('letterSpacing' in c)c.letterSpacing=(size>=50?'-1.6px':(size>20?'-0.3px':'0px'));
    }
    const segmenter=typeof Intl!=='undefined'&&Intl.Segmenter?new Intl.Segmenter(undefined,{granularity:'grapheme'}):null;
    function text(label,x,y,size,weight=500,color=white,align='center',max=1400){
        c.save();font(size,weight);c.fillStyle=color;c.textAlign=align;c.textBaseline='middle';
        if(c.measureText(label).width>max){
            let title=segmenter?Array.from(segmenter.segment(label),s=>s.segment):Array.from(label);
            while(title.length>1&&c.measureText(title.join('')+'…').width>max)title.pop();
            let out=title.join('');
            if(out.split('\u2068').length>out.split('\u2069').length)out+='\u2069';
            label=out+'…';
        }
        c.fillText(label,x,y);c.restore();
    }
    function value(a,b,t){return 'rgb('+a.map((m,i)=>Math.round(mix(m,b[i],t))).join(',')+')';}
    function depth(blur,dy,alpha){
        c.shadowBlur=blur*density;c.shadowOffsetY=dy*density;c.shadowColor='rgba(1,6,18,'+alpha+')';
    }
    function toggle(key,label,v,hover){
        const [x,y,w,h]=rects[key];
        const on=clamp(v);
        if(hover===key)round(x,y,w,h,h/2,'#f0f7ff10');
        const width=w-38;
        font(22,500);
        const l=Math.round((width-(c.measureText(label).width+18+57))/2);
        const xx=x+19+l,cy=y+h/2;
        text(label,xx,cy-1,22,500,white,'left');
        const sx=x+w-19-l-57;
        round(sx,cy-16,57,32,16,value([37,46,65],[171,220,255],on),'#ebf6ff59',1.2);
        c.save();depth(4,1,.18);
        const pos=mix(16,41,on);
        const widthB=23+5*(1-Math.abs(.5-on)*2);
        round(sx+pos-widthB/2,cy-11.5,widthB,23,12,value([244,249,255],[22,48,68],on));
        c.restore();
    }
    function button(rect,label,hover,press){
        const [x,y,w,h]=rect;
        c.save();
        c.translate(x+w/2,y+h/2+press*1.2);
        depth(18,6,.12);
        const g=c.createLinearGradient(0,-h/2,0,h/2);
        g.addColorStop(0,hover?'#f2fbff':'#ddf2ff');g.addColorStop(1,hover?'#d9efff':'#c3e4fb');
        const inset=press*2;
        round(-w/2+inset,-h/2+inset,w-2*inset,h-2*inset,h/2,g,'#ffffff56');
        c.shadowColor='#00000000';text(label,0,-1,28,600,black);c.restore();
    }
    function nameWidth(name){
        const typed=name.trim();
        font(26,600);
        return Math.max(536,Math.min(986,c.measureText('Good morning'+(typed?', \u2068'+typed+'\u2069':'')).width+330));
    }
    // One capsule for the preview. A fixed clip is in stage coordinates,
    // independent of the downward translation of the capsule itself.
    const shelfY=574,clipY=617,delay=.54;
    function previewGeometry(p,ui){
        // Let the button clear the travel path before moving the pill. The
        // native destination is independent of the inset setup artboard.
        const t=ui.dock?clamp((p-5.12)/.88):0;
        const flight=smooth(t);
        const arrive=flight*(2-flight),spread=between(p,5.035,5.56);
        const f=ui.frame||{left:0,top:0,width:1,height:1};
        const goal=ui.dock&&{
            lead:ui.reduced?0:(ui.dock.lead||0)*vH/f.height,
            mid:(ui.dock.x-f.left)*vW/f.width,y:(ui.dock.y-f.top)*vH/f.height,
            w:ui.dock.w*vW/f.width,h:ui.dock.h*vH/f.height,
        };
        const intoPrefs=between(p,2.23,2.97);
        const ready=between(p,1.7,2)*mix(ui.reveal??0,1,intoPrefs);
        const typed=(p<=2.19&&ui.settled!=null?ui.settled:ui.name).trim();
        const label='Good morning'+(typed?', \u2068'+typed+'\u2069':'');
        const notify=ui.notify*between(p,3.68,4)*(1-between(p,4.29,4.95));
        const hide=clamp(ui.hide);
        const width=mix(mix(nameWidth(typed),626,notify)+ui.effect*26,goal?.w||536,arrive)-24*(1-ready);
        const height=mix(76+28*notify,goal?.h||76,arrive);
        const mid=mix(800,goal?.mid??800,arrive);
        // Transfer to the compositor while the pill is still moving. The
        // terminal velocity is 8 * lead per unit of flight time. X and size
        // have already settled, so the native controls can immediately slide.
        const tail=(goal?.lead||0)*t*t*(1+10*(1-t));
        const y=mix(shelfY,goal?.y??shelfY,flight)-tail+(1-ready)*25+hide*94;
        const opacity=ready*(1-between(hide,.025,.985));
        return {arrive,spread,ready,typed,label,notify,hide,width,height,mid,y,opacity,clipY};
    }
    function preview(t,p,ui){
        const {arrive,spread,ready,label,notify,hide,width,height,mid,y,opacity}=previewGeometry(p,ui);
        if(opacity<.001)return;
        const x=mid-width/2,top=y-height/2;
        const edge=height/2;
        const sm=1-between(spread,0,.42);
        const shadowFade=1-between(hide,0,.06);
        c.save();
        if(hide>.001){
            const clipBottom=mix(clipY+48,clipY,between(hide,0,.053));
            c.beginPath();c.rect(0,0,1600,clipBottom);c.clip();
        }
        layer(opacity,0,()=>{
            const g=c.createLinearGradient(0,top,0,top+height);
            g.addColorStop(0,'rgba(36,42,56,.98)');
            g.addColorStop(.44,'rgba(26,31,43,.98)');
            g.addColorStop(1,'rgba(17,21,31,.99)');
            const rim=c.createLinearGradient(0,top,0,top+height);
            rim.addColorStop(0,'#d7e5ff58');rim.addColorStop(.50,'#c9dbff26');rim.addColorStop(1,'#bacdf532');
            const blur=mix(24,height*10/42,spread),sdy=mix(11,height*3/42,spread),sa=mix(.32,.39,spread)*shadowFade;
            layer(1-spread,0,()=>{
                c.save();depth(blur,sdy,sa);
                round(x,top,width,height,edge,g);c.restore();
                round(x+.7,top+.7,width-1.4,height-1.4,edge-.7,null,rim,1.4);
            });
            layer(spread,0,()=>{
                const inset=height*.37/42;
                const nf=c.createLinearGradient(x+width*.12,top,x+width*.85,top+height);
                nf.addColorStop(0,'rgba(25,35,54,.988)');
                nf.addColorStop(.58,'rgba(16,22,34,.988)');
                nf.addColorStop(1,'rgba(32,29,42,.988)');
                const nrim=c.createLinearGradient(x+width*.12,top,x+width*.85,top+height);
                nrim.addColorStop(0,'rgba(222,238,255,.133)');
                nrim.addColorStop(.53,'rgba(255,255,255,.051)');
                nrim.addColorStop(1,'rgba(200,218,255,.012)');
                c.save();depth(blur,sdy,sa);
                round(x+inset,top+inset,width-inset*2,height-inset*2,edge-inset,nf);c.restore();
                round(x+inset,top+inset,width-inset*2,height-inset*2,edge-inset,null,nrim,inset*2);
            });
            const side=114;
            layer(sm,0,()=>{
                text('10:02',x+side/2+2,y-1,22,500,'#c1cddd');
                text('82%',x+width-side/2-2,y-1,22,500,'#c1cddd');
                const lh=23+9*notify;
                for(let x0 of [x+side,x+width-side]){
                    round(x0-.62,y-lh/2,1.24,lh,.6,'#e7efff39');
                }
            });
            const active=ui.effect;
            const room=mix(width-2*side-40,width-40,spread);
            layer((1-between(notify,0,.46))*(1-between(active,0,.48)),-7*notify+4*(1-ready),()=>{
                const finalLabel=ui.dock?.label||label;
                const fontSize=mix(26,height*15/42,spread);
                const swap=finalLabel===label?0:between(spread,0,.72);
                layer(1-swap,-3*swap,()=>text(label,mid,y-1,fontSize,600,white,'center',room));
                layer(swap,3*(1-swap),()=>text(finalLabel,mid,y-height/84,fontSize,600,'#fafbfd','center',room));
            });
            layer(between(notify,.35,1),10*(1-notify),()=>{
                text('Maya',x+side+32,y-19,24,600,white,'left');
                text('now',x+width-side-32,y-19,18,400,'#b7c7dc','right');
                text('See you at 7?',x+side+32,y+16,22,400,'#e0e9f5','left');
            });
            layer(between(active,.44,1)*(1-notify),7*(1-active),()=>{
                text(ui.action,mid,y-1,23,500,white,'center',room);
            });
        });
        c.restore();
    }
    function paint(t,ui){
        const unit=Math.min(canvas.width/vW,canvas.height/vH);
        const dx=(canvas.width/unit-vW)/2,dy=(canvas.height/unit-vH)/2;
        c.setTransform(unit,0,0,unit,unit*dx,unit*dy);
        c.globalAlpha=1;
        sky(ui.reduced?4:t,dx,dy,!!ui.reduced);
        const p=ui.step;
        if(p>=6&&!ui.reduced&&!backdrop)retainSky();
        const f=ui.frame||{left:dx*unit/canvas.width,top:dy*unit/canvas.height,
            width:vW*unit/canvas.width,height:vH*unit/canvas.height};
        density=canvas.width*f.width/vW;
        c.setTransform(density,0,0,canvas.height*f.height/vH,canvas.width*f.left,canvas.height*f.top);
        const h=ui.hover;
        c.globalAlpha=ui.skipAlpha??1;
        const trimName=ui.name.trim();
        const labels=['Thanks for downloading Glint','Let’s set this up real quick.','What should we call you?','Make the dock yours','See alerts in the dock?',trimName?'You’re all set, \u2068'+trimName+'\u2069.':'You’re all set.'];
        for(let i=0;i<labels.length;i++){
            const d=i-p;
            const opacity=i===5&&p>5?1-between(p,5,5.27):1-between(Math.abs(d),.04,.56);
            const primary=i<2;
            const y=primary?447:245;
            layer(opacity*(i===0?between(ui.intro??t,0,.56):1),Math.round(24*d),()=>{
                let heading=labels[i];
                if(i===5){
                    font(68,600);
                    if(c.measureText(heading).width>1340)heading='You’re all set.';
                }
                text(heading,800,y,primary?76:68,600,white,'center',1380);
            });
        }
        const nav=between(p,1.48,2)*(1-between(p,4.1,4.55));
        if(nav>0){
            layer(nav,0,()=>{
                text('Skip setup',rects.skip[0]+165,rects.skip[1]+28,21,450,h==='skip'?white:'#d9e4f2','right');
                text('Back',684.5,727,28,600,h==='back'?white:'#dae4f1');
                button(rects.go,'',h==='go',ui.press);
                const change=between(p,3.25,3.75);
                layer(1-between(change,0,.52),-4*change,()=>text('Continue',888,727+ui.press,28,600,black));
                layer(between(change,.49,1),4*(1-change),()=>text('Finish',888,727+ui.press,28,600,black));
            });
        }
        for(let i=2;i<=4;i++){
            const d=i-p;
            const opacity=1-between(Math.abs(d),.08,.55);
            layer(opacity,27*d,()=>{
                if(i===2){
                    const [x,y,w,h]=rects.name;
                    const focused=ui.focus||ui.hover==='name';
                    c.save();depth(20,8,.08);
                    round(x,y,w,h,h/2,'#212a3c85',focused?'#c2e7ffcc':'#dfedff69',focused?2:1.4);c.restore();
                    if(!ui.liveInput){
                        let label=ui.name||'Display name';
                        text(label,x+32,y+h/2-2,28,400,ui.name?white:'#cad6e7','left',w-64);
                        if(ui.focus&&ui.name&&Math.cos(t*6)>.05){
                            font(28,400);let end=Math.min(x+w-31,x+35+c.measureText(ui.name).width);
                            round(end,y+21,2,32,1,cool);
                        }
                    }
                } else if(i===3){
                    toggle('start','Start at sign-in',ui.start,h);
                    toggle('win','Open with Win',ui.win,h);
                    toggle('auto','Auto-hide dock',ui.auto,h);
                } else {
                    toggle('notify','Show notifications',ui.notify,h);
                    if(ui.denied)text('Access is off. You can change this in Windows Settings.',800,451,20,400,'#e1e7f2');
                    else {
                        layer(1-between(ui.notify,0,.46),0,()=>text('You can turn this on later.',800,451,20,400,'#e1e7f2'));
                        layer(between(ui.notify,.5,1),0,()=>text(ui.granted?'Alerts will appear in the center pill.':'Windows will ask for permission.',800,451,20,400,'#e1e7f2'));
                    }
                }
            });
        }
        const last=1-between(Math.abs(p-5),0,.57);
        layer(p>5?1-between(p,5,5.22):last,20*(5-p),()=>{
            text(ui.win?'Press the Windows key to open Glint.':'Click the center of the dock to open Glint.',800,403,27,400,'#e5edf8');
        });
        layer(p>5?1-between(p,5,5.12):last,20*(5-p),()=>{
            button(rects.finish,'Show my dock',h==='finish',ui.press);
        });
        preview(t,p,ui);
    }
    const base={step:0,reveal:0,name:'',hover:'',focus:false,notify:0,auto:0,win:1,start:0,press:0,pulse:0,hide:0,effect:0,action:''};
    function intro(t){
        return between(t,1.88,2.61)+between(t,4.05,4.91);
    }
    return {paint,intro,base,rects,clamp,between,smooth,nameWidth,previewGeometry,delay,skyFrame};
}
