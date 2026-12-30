import {times,round,paint,path,stroke,group,rect,grad,scene} from './canvas.mjs';

import {sky} from './night.mjs';

const twilight=[
  ['#08162a','#193554','#50e6d8','#2e91de','#2239a1','#101844','#98eef7'],
  ['#120c25','#382145','#fb9572','#bc4672','#7c3089','#291444','#ffa9cc'],
  ['#061920','#113a40','#97e391','#20b19e','#12728e','#192c50','#c7ffcf'],
  ['#11152c','#392855','#ffc991','#d36994','#5531b0','#212247','#e2bdf7']
];
// Ribbons are ruled surfaces between pairs of cubic splines. Bake the lines
// into the SVG once, so scrolling never needs a JS canvas loop or filters.
const palettes = [
  ['#ebf3ff','#c7e2fc','#64def0','#287bde','#333eae','#283071','#eefbff'],
  ['#fff0e9','#ffd7cf','#ffb061','#ff676c','#ae3885','#632871','#fff3d9'],
  ['#e5f6f0','#b3e5dd','#bdef83','#2cc9a8','#098894','#084b68','#efffdc'],
  ['#f7ecfa','#eadaff','#ffb781','#ea7ead','#9363da','#493599','#fff2db'],
];

const weaves = [
  [
    [[-30,375,220,396,360,300,460,204,597,72,722,74,850,210],
     [-30,475,250,392,300,253,501,336,669,409,774,335,850,109]],
    [[-30,407,265,407,359,179,539,227,686,267,713,392,850,271],
     [-30,412,280,348,420,475,581,294,689,173,801,161,850,310]],
    [[-40,440,309,399,494,384,574,262,663,124,685,104,846,91],
     [-40,485,400,527,459,273,605,235,707,208,730,297,846,332]]
  ],
  [
    [[-40,426,349,368,367,378,456,245,540,122,630,61,830,188],
     [-40,360,313,346,479,339,594,235,685,157,752,200,830,235]],
    [[-50,409,281,390,445,260,532,210,678,126,684,519,881,243],
     [-50,440,334,410,465,457,558,235,698,-99,677,319,881,303]],
    [[-40,474,394,388,491,108,619,292,719,437,747,393,832,191],
     [-40,454,354,423,516,415,637,304,718,227,778,280,832,232]]
  ],
  [
    [[0,382,325,358,298,238,472,221,615,209,656,36,871,137],
     [0,460,319,403,484,363,547,271,626,159,739,272,871,93]],
    [[-40,463,378,305,345,80,545,167,725,248,747,290,850,141],
     [-40,415,357,392,393,219,572,207,748,194,761,304,850,415]],
    [[-50,390,251,352,419,413,568,241,650,140,732,345,871,143],
     [-50,550,386,508,537,300,605,285,734,257,736,184,871,307]]
  ],
  [
    [[-40,478,418,407,411,126,582,126,743,126,736,387,824,312],
     [-40,441,458,369,444,233,617,164,743,115,757,137,824,150]],
    [[-60,423,236,351,410,328,541,259,705,167,701,416,839,238],
     [-60,535,373,485,410,365,545,223,695,63,705,198,839,312]],
    [[-40,454,361,389,394,183,557,211,711,238,760,445,842,194],
     [-40,482,378,433,475,337,600,279,712,223,773,165,842,177]]
  ]
];

function curve(p) {
  return `M${p[0]} ${p[1]}C${p.slice(2).join(' ')}`;
}

function ribbon([a,b],id,thread,opacity) {
  // Reverse the second edge so the two paths close without a diagonal.
  const reverse=[];
  for(let j=b.length-2;j>=0;j-=2)reverse.push(b[j],b[j+1]);
  const fill=path(curve(a)+`L${reverse[0]} ${reverse[1]}C${reverse.slice(2).join(' ')}Z`,paint(id));
  const lines=times(29,i=>{
    const t=Math.pow(i/28,1.35);
    return curve(a.map((v,k)=>round(v+(b[k]-v)*t)));
  });
  return group(fill+stroke(lines,thread,.95,'opacity=".54"')+stroke(curve(a),thread,1.75),'',opacity);
}

export function silk(index,dark=false) {
  const [base,haze,light,mid,rich,deep,thread]=(dark?twilight:palettes)[index];
  const defs=grad('sky',[base,haze,base],.89,.51,.19,.16)+
    grad('veil',[[base,0,.82],[base,.29,.72],[base,.58,0]],1,0)+
    grad('a',[haze,[light,.45],mid,rich],.87,1,.25,0)+
    grad('b',[light,[rich,.43],mid,[deep,.85],light],1,.32,.22,.87)+
    grad('c',[haze,mid,[light,.58],rich,deep],1,.85,.28,.25);
  const [upper,center,lower]=weaves[index];
  return scene(defs,rect(0,0,800,560,paint('sky'))+(dark?sky(index,false):'')+
    ribbon(upper,'a',thread,.92)+ribbon(center,'b',thread,.94)+
    ribbon(lower,'c',thread,.89)+rect(0,0,800,560,paint('veil')));
}
