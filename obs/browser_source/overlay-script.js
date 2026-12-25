(() => {
  'use strict';
  const gpuCanvas = document.getElementById('overlay');
  const fallbackCanvas = document.getElementById('overlayFallback');
  const toast = document.getElementById('toast');
  const status = document.getElementById('status');
  const API = location.origin + '/v1';
  const particles = [], trails = [], pulses = [];
  let gl = null, ctx = null, program = null, gpuActive = false, vao = null, uniforms = {};
  let state = null, pollBusy = false, lastFrame = 0, lastHeartbeat = 0;
  let x = 0, y = 0, targetX = 0, targetY = 0, initialized = false;
  let lastButtons = new Set(), lastTrailAt = 0, fpsFrames = 0, fpsStart = performance.now(), fps = 0;
  let activeToastId = '', particleLastAt = 0;
  let audioContext = null;
  const soundedEvents = new Set();
  let canvas = gpuCanvas;

  function compileShader(type, source) {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, source); gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
      const message = gl.getShaderInfoLog(shader); gl.deleteShader(shader); throw new Error(message || 'Shader compile failed');
    }
    return shader;
  }
  function initGPU() {
    gl = gpuCanvas.getContext('webgl2', {alpha:true, antialias:true, premultipliedAlpha:false, preserveDrawingBuffer:false, powerPreference:'high-performance'});
    if (!gl) return false;
    const vs = `#version 300 es
      precision highp float;
      const vec2 P[3] = vec2[3](vec2(-1.0,-1.0),vec2(3.0,-1.0),vec2(-1.0,3.0));
      void main(){ gl_Position=vec4(P[gl_VertexID],0.0,1.0); }
    `;
    const fs = `#version 300 es
      precision highp float;
      out vec4 outColor;
      uniform vec2 uCursor;
      uniform float uRadius;
      uniform float uThickness;
      uniform float uScale;
      uniform vec3 uColor;
      uniform float uRingEnabled;
      uniform float uParticlesEnabled;
      uniform vec2 uTrailPos[24];
      uniform float uTrailLife[24];
      uniform vec2 uClickPos[4];
      uniform float uClickAge[4];
      void main(){
        vec2 p=gl_FragCoord.xy;
        float d=distance(p,uCursor);
        float alpha=0.0;
        if(uRingEnabled>0.5){
          float edge=abs(d-uRadius);
          float core=1.0-smoothstep(uThickness*0.42,uThickness*0.62+1.2,edge);
          float glow=exp(-edge/(7.5*uScale))*0.24;
          float center=1.0-smoothstep(1.2*uScale,3.2*uScale,d);
          alpha=max(alpha,max(core,glow));
          alpha=max(alpha,center*0.95);
        }
        if(uParticlesEnabled>0.5){
          for(int i=0;i<24;i++){
            float life=uTrailLife[i];
            if(life>0.001){
              float td=distance(p,uTrailPos[i]);
              float bead=1.0-smoothstep(0.65*uScale,1.8*uScale,td);
              float halo=exp(-td/(5.0*uScale))*0.18;
              alpha=max(alpha,(bead*0.75+halo)*life);
            }
          }
        }
        for(int i=0;i<4;i++){
          float age=uClickAge[i];
          if(age>=0.0 && age<1.0){
            float rippleRadius=uRadius+age*54.0*uScale;
            float ripple=exp(-abs(distance(p,uClickPos[i])-rippleRadius)/(2.0*uScale));
            alpha=max(alpha,ripple*(1.0-age)*0.85);
          }
        }
        outColor=vec4(uColor,clamp(alpha,0.0,1.0));
      }
    `;
    const vertex = compileShader(gl.VERTEX_SHADER, vs), fragment = compileShader(gl.FRAGMENT_SHADER, fs);
    program = gl.createProgram(); gl.attachShader(program, vertex); gl.attachShader(program, fragment); gl.linkProgram(program);
    gl.deleteShader(vertex); gl.deleteShader(fragment);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(program) || 'Shader link failed');
    uniforms = {
      cursor:gl.getUniformLocation(program,'uCursor'), radius:gl.getUniformLocation(program,'uRadius'),
      thickness:gl.getUniformLocation(program,'uThickness'), scale:gl.getUniformLocation(program,'uScale'),
      color:gl.getUniformLocation(program,'uColor'), ring:gl.getUniformLocation(program,'uRingEnabled'),
      particles:gl.getUniformLocation(program,'uParticlesEnabled'), trailPos:gl.getUniformLocation(program,'uTrailPos[0]'),
      trailLife:gl.getUniformLocation(program,'uTrailLife[0]'), clickPos:gl.getUniformLocation(program,'uClickPos[0]'),
      clickAge:gl.getUniformLocation(program,'uClickAge[0]')
    };
    vao=gl.createVertexArray(); gl.bindVertexArray(vao);
    gl.enable(gl.BLEND); gl.blendFunc(gl.SRC_ALPHA,gl.ONE_MINUS_SRC_ALPHA);
    gpuActive=true; fallbackCanvas.style.display='none'; gpuCanvas.style.display='block'; canvas=gpuCanvas;
    return true;
  }
  try { initGPU(); } catch(e) { gpuActive=false; gl=null; status.textContent='GPU shader unavailable — using Canvas fallback'; }
  if (!gpuActive) {
    gpuCanvas.style.display='none'; fallbackCanvas.style.display='block'; canvas=fallbackCanvas;
    ctx=canvas.getContext('2d',{alpha:true,desynchronized:true});
  }
  function resize(){
    const dpr=Math.max(1,Math.min(2,window.devicePixelRatio||1));
    const w=Math.max(1,Math.round(innerWidth*dpr)),h=Math.max(1,Math.round(innerHeight*dpr));
    for(const c of [gpuCanvas,fallbackCanvas]) if(c.width!==w||c.height!==h){c.width=w;c.height=h;}
    if(gpuActive) gl.viewport(0,0,gpuCanvas.width,gpuCanvas.height);
  }
  addEventListener('resize',resize);resize();
  function post(path,body){return fetch(API+path,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body),keepalive:true}).catch(()=>{});}
  async function poll(){
    if(pollBusy)return;pollBusy=true;
    try{const response=await fetch(API+'/source/state',{cache:'no-store'});if(!response.ok)throw Error('HTTP '+response.status);state=await response.json();status.textContent=gpuActive?'Rubber Ring · GPU renderer':'Rubber Ring · Canvas fallback';}
    catch(e){status.textContent='Rubber Ring disconnected';}
    finally{pollBusy=false;}
  }
  async function pollLoop(){await poll();setTimeout(pollLoop,16);}pollLoop();
  function mapCursor(){
    if(!state)return;
    const p=state.position||{},profile=state.profile||{},m=profile.monitor||{x:0,y:0,width:1920,height:1080},out=profile.output||{width:innerWidth,height:innerHeight};
    const mw=Math.max(1,Number(m.width)||1),mh=Math.max(1,Number(m.height)||1);
    targetX=((Number(p.x||0)-Number(m.x||0))/mw)*Number(out.width||innerWidth)*(canvas.width/Math.max(1,Number(out.width||innerWidth)))+Number(profile.cursor_offset_x||0)*(canvas.width/Math.max(1,Number(out.width||innerWidth)));
    targetY=((Number(p.y||0)-Number(m.y||0))/mh)*Number(out.height||innerHeight)*(canvas.height/Math.max(1,Number(out.height||innerHeight)))+Number(profile.cursor_offset_y||0)*(canvas.height/Math.max(1,Number(out.height||innerHeight)));
    if(!initialized){x=targetX;y=targetY;initialized=true;}
    const buttons=new Set(p.buttons||[]);
    for(const b of buttons)if(!lastButtons.has(b)){pulses.unshift({start:performance.now(),x:targetX,y:targetY});if(pulses.length>4)pulses.pop();}
    lastButtons=buttons;
  }
  function playSound(kind){
    try{
      const AudioContextCtor=window.AudioContext||window.webkitAudioContext;
      if(!AudioContextCtor)return;
      if(!audioContext)audioContext=new AudioContextCtor();
      if(audioContext.state==='suspended')audioContext.resume().catch(()=>{});
      const patterns={success:[587.33,783.99],notification:[523.25,659.25],warning:[440,329.63],
        chime:[659.25,783.99,987.77],soft:[392,523.25]};
      const notes=patterns[kind]||patterns.notification;
      const now=audioContext.currentTime;
      notes.forEach((frequency,index)=>{
        const start=now+index*.105,osc=audioContext.createOscillator(),gain=audioContext.createGain();
        osc.type='sine';osc.frequency.setValueAtTime(frequency,start);
        gain.gain.setValueAtTime(.0001,start);gain.gain.exponentialRampToValueAtTime(.055,start+.025);
        gain.gain.exponentialRampToValueAtTime(.0001,start+.24);
        osc.connect(gain);gain.connect(audioContext.destination);osc.start(start);osc.stop(start+.26);
      });
    }catch(_e){/* Audio can be blocked by the Browser Source autoplay policy. */}
  }
  function colorRGB(hex){
    let h=String(hex||'#8b5cf6').replace('#','');if(h.length===3)h=h.split('').map(c=>c+c).join('');
    const n=parseInt(h,16);return Number.isFinite(n)?[(n>>16&255)/255,(n>>8&255)/255,(n&255)/255]:[.545,.36,.965];
  }
  function updateTrail(now){
    if(Math.hypot(targetX-x,targetY-y)>1.5 && now-lastTrailAt>20){trails.unshift({x,y,born:now});lastTrailAt=now;if(trails.length>24)trails.pop();}
  }
  function spawnFallbackParticles(now,profile,color,particleEnabled,densityOverride){
    if(!particleEnabled)return;
    const density=Math.max(0,Math.min(3,densityOverride));
    if(density<=0||now-particleLastAt<Math.max(12,35/density))return;particleLastAt=now;
    for(let i=0;i<Math.ceil(density*2);i++){const a=Math.random()*Math.PI*2,r=Math.random()*7;particles.push({x:x+Math.cos(a)*r,y:y+Math.sin(a)*r,vx:(Math.random()-.5)*.8,vy:(Math.random()-.5)*.8,born:now,life:500+Math.random()*450,size:1+Math.random()*2});}
    if(particles.length>220)particles.splice(0,particles.length-220);
  }
  function renderGPU(now,profile,events,scale,radius,thickness,color,ringEnabled,particleEnabled,density){
    gl.clearColor(0,0,0,0);gl.clear(gl.COLOR_BUFFER_BIT);gl.useProgram(program);gl.bindVertexArray(vao);
    gl.uniform2f(uniforms.cursor,x,canvas.height-y);gl.uniform1f(uniforms.radius,radius);gl.uniform1f(uniforms.thickness,thickness);
    gl.uniform1f(uniforms.scale,scale);gl.uniform3fv(uniforms.color,colorRGB(color));gl.uniform1f(uniforms.ring,ringEnabled?1:0);gl.uniform1f(uniforms.particles,particleEnabled?1:0);
    const trailPos=new Float32Array(48),trailLife=new Float32Array(24);
    for(let i=0;i<Math.min(24,trails.length,Math.ceil(density*8));i++){const t=trails[i];trailPos[i*2]=t.x;trailPos[i*2+1]=canvas.height-t.y;trailLife[i]=Math.max(0,1-(now-t.born)/850);}
    gl.uniform2fv(uniforms.trailPos,trailPos);gl.uniform1fv(uniforms.trailLife,trailLife);
    const clickPos=new Float32Array(8),clickAge=new Float32Array(4);clickAge.fill(-1);
    for(let i=0;i<Math.min(4,pulses.length);i++){const p=pulses[i];clickPos[i*2]=p.x;clickPos[i*2+1]=canvas.height-p.y;clickAge[i]=(now-p.start)/700;}
    gl.uniform2fv(uniforms.clickPos,clickPos);gl.uniform1fv(uniforms.clickAge,clickAge);
    gl.drawArrays(gl.TRIANGLES,0,3);
  }
  function renderFallback(now,profile,scale,radius,thickness,color,ringEnabled,particleEnabled,density){
    ctx.clearRect(0,0,canvas.width,canvas.height);spawnFallbackParticles(now,profile,color,particleEnabled,density);
    const cssColor=color;ctx.save();
    if(particleEnabled)for(let i=particles.length-1;i>=0;i--){const p=particles[i],t=(now-p.born)/p.life;if(t>=1){particles.splice(i,1);continue;}p.x+=p.vx;p.y+=p.vy;p.vx*=.985;p.vy*=.985;ctx.fillStyle=cssColor;ctx.globalAlpha=(1-t)*.65;ctx.beginPath();ctx.arc(p.x,p.y,p.size*scale,0,Math.PI*2);ctx.fill();}
    ctx.globalAlpha=1;
    if(ringEnabled){ctx.shadowColor=cssColor;ctx.shadowBlur=18*scale;ctx.strokeStyle=cssColor;ctx.lineWidth=thickness;ctx.beginPath();ctx.arc(x,y,radius*(1+Math.sin(now/260)*.035),0,Math.PI*2);ctx.stroke();ctx.shadowBlur=0;ctx.fillStyle=cssColor;ctx.beginPath();ctx.arc(x,y,Math.max(2,2.4*scale),0,Math.PI*2);ctx.fill();}
    for(let i=pulses.length-1;i>=0;i--){const p=pulses[i],t=(now-p.start)/700;if(t>=1){pulses.splice(i,1);continue;}ctx.globalAlpha=1-t;ctx.strokeStyle=cssColor;ctx.lineWidth=2.5*scale*(1-t);ctx.beginPath();ctx.arc(p.x,p.y,radius+8*scale+t*54*scale,0,Math.PI*2);ctx.stroke();}
    ctx.restore();
  }
  function draw(now){
    mapCursor();
    const profile=(state&&state.profile)||{},events=(state&&state.events&&state.events.active)||[];
    const fpsTarget=profile.quality==='battery'?30:profile.quality==='smooth'?120:profile.quality==='unlimited'?240:Number(profile.target_fps||60);
    const interval=1000/Math.max(15,Math.min(240,fpsTarget));
    if(now-lastFrame<interval*.8){requestAnimationFrame(draw);return;}
    lastFrame=now;
    const ease=(profile.quality==='smooth'||profile.quality==='unlimited')?0.34:0.24;
    x+=(targetX-x)*ease;y+=(targetY-y)*ease;updateTrail(now);
    const scale=Math.max(.25,Math.min(4,Number(profile.scale||1))),radius=Math.max(4,Number(profile.ring_radius||24))*scale,thickness=Math.max(1,Number(profile.ring_thickness||3))*scale;
    const activeColor=events.find(e=>e.color)?.color||profile.ring_color||'#8b5cf6';
    const ringEnabled=profile.show_ring!==false||events.some(e=>e.layers&&e.layers.ring);
    const eventParticles=events.some(e=>e.layers&&e.layers.particles);
    const density=Math.max(0,Math.min(3,Number(profile.particle_density??1)));
    const particleEnabled=(profile.show_particles!==false&&density>0)||eventParticles;
    const renderDensity=eventParticles?Math.max(1,density):density;
    if(gpuActive)renderGPU(now,profile,events,scale,radius,thickness,activeColor,ringEnabled,particleEnabled,renderDensity);
    else renderFallback(now,profile,scale,radius,thickness,activeColor,ringEnabled,particleEnabled,renderDensity);
    for(const event of events){
      if(event.sound&&!soundedEvents.has(event.event_id)){playSound(event.sound);soundedEvents.add(event.event_id);}
    }
    if(soundedEvents.size>64){const first=soundedEvents.values().next().value;soundedEvents.delete(first);}
    const toastEvent=events.find(e=>e.layers&&e.layers.toast);
    if(toastEvent){if(activeToastId!==toastEvent.event_id){activeToastId=toastEvent.event_id;toast.textContent=toastEvent.text||toastEvent.name;toast.classList.add('visible');}}
    else if(activeToastId){activeToastId='';toast.classList.remove('visible');}
    fpsFrames++;if(now-fpsStart>=1000){fps=fpsFrames*1000/(now-fpsStart);fpsFrames=0;fpsStart=now;}
    if(now-lastHeartbeat>5000){lastHeartbeat=now;post('/diagnostics',{fps:Number(fps.toFixed(1)),browser_source:gpuActive?'connected-gpu':'connected-canvas'});}
    requestAnimationFrame(draw);
  }
  post('/diagnostics',{browser_source:gpuActive?'connected-gpu':'connected-canvas'});
  requestAnimationFrame(draw);
})();
