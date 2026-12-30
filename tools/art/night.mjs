// Fixed stars, moonlight and beacon beams are drawn at build time. No filters
// or animation loops are required to render the prints on a device.
import { times,round,seed,path,stroke,circle,rect,group,grad,paint } from './canvas.mjs';

export const beams=grad('beam',[['#ffe7a0',0,.04],['#ffe6ad',1,.56]],1,0)+
  grad('aurora',[['#56ffd9',0,0],['#56ffd9',.75,.42],['#d6edff',1,0]],.24,1,.14,.02);

export function sky(index, moon=true) {
  const rand=seed(240+index);
  const [x,y,r]=[[502,162,43],[666,128,39],[543,142,38],[518,177,53]][index];
  const night=times(113,i=>{
    const u=round(800*rand()),v=round(6+rand()*286);
    if(Math.hypot(x-u,y-v)<r+6 && moon)return '';
    if(i%12===0){
      return group(path('M-7 0 Q0 0 0 -10 Q0 0 7 0 Q0 0 0 10 Q0 0 -7 0','#ecf6ff'),
        'translate('+u+' '+v+') scale('+round(.5+.6*rand())+')');
    }
    return circle(u,v,round(.75+rand()*1.85),i%3?'#dbecff':'#fce3ae','opacity="'+round(.42+rand()*.57)+'"');
  });
  const glow=times(5,i=>circle(x,y,round(r*(1.21+i*.25)),'#acd8ff','opacity=".055"'));
  const phase=index===1 || index===3 ? circle(x,y,r,'#fff2ca')+group(
    circle(x-r*.4,y+r*.21,r*.2,'#ffddb4')+circle(x+r*.1,y+r*.53,r*.09,'#eec9a5'),'',.44)
    : group(path('M15 -41 A44 44 0 1 0 39 21 A41 41 0 0 1 15 -41Z','#fff4c9'),'translate('+x+' '+y+')');
  return night+(moon?glow+phase:'');
}
export const beacon=path('M639 146L811 102V161L639 150Z',paint('beam'),'transform="translate(1278 0) scale(-1 1)"')+
  group(path('M639 146L803 120V163L639 150Z','#fff0a8'),'',.21)+
  circle(639,148,26,'#ffd780','opacity=".12"')+
  rect(633,142,13,11,'#ffedac')+rect(594,247,7,13,'#ffc677')+rect(606,247,7,13,'#ffd999')+rect(637,174,4,7,'#ffe17d');
export const aurora=path('M12 20C310 358 450 53 813 -17V95C477 33 357 394 12 119Z',paint('aurora'))+
  stroke('M289 229Q371 274 532 143T800 76','#9fffe9',2,'opacity=".24"');
export const trainLights=group(path('M457 263L329 265L329 290L457 267Z',paint('beam'))+
  times(2,i=>times(6,j=>rect(571+i*114+j*17,246,13,13,j%4===0?'#ffc673':'#ffeca5',2)))+
  path('M462 244h20v13h-25Z M486 244h13v13h-13Z M509 244h21v13h-21Z M533 244h21v13h-21Z','#ffda89'));
export const lanterns=times(10,i=>circle(618+i*22,350-i*6,round(1.5+i*.14),i%3?'#ffc879':'#fff2be'))+
  circle(461,333,3.2,'#ffc783')+circle(461,333,10,'#ffc783','opacity=".17"');

// Map the flat inks shared by the day and evening editions of the same
// engraving. Each palette is intentionally explicit and independent of theme.
const inks={
  '#18455b':'#0c192c','#f9f1d6':'#c1dce3','#dc5e45':'#ce614a','#c7dcd9':'#6c91ab',
  '#fff0c4':'#9ee1e6','#aadcd8':'#3385a0','#a6c4c6':'#407291','#789fa9':'#1f4d6b',
  '#70978a':'#356579','#1a5667':'#132e42','#e9e8cf':'#7fb8cb',
  '#505789':'#163357','#f7cbcb':'#709fc1','#9895b3':'#496888','#656d96':'#283f65',
  '#8b7da4':'#1c3961','#4c517e':'#122744','#2c3a60':'#0d1830','#424467':'#142335',
  '#2c3458':'#0b1525','#ffe6ca':'#accce7','#edd4cd':'#93cdd1',
  '#24434c':'#0c1829','#566f67':'#193249','#719683':'#1f4860','#dec9a2':'#42647d',
  '#f9d9a9':'#6391a5','#cf4a30':'#aa493f','#fffbef':'#bcd5ef',
  '#523846':'#111d35','#482e42':'#0e172e','#b65536':'#864054','#e2997b':'#575587',
  '#c67865':'#3b4773','#965a61':'#28355a','#ffe4ac':'#ffdfac','#fad4b4':'#b29cc8'
};
export function nightInk(svg) {
  return svg.replace(/#[0-9a-f]{6}/gi,c=>inks[c]||c);
}
export function nightPress(svg) {
  const press={'#ef5437':'#f77b5b','#214aa3':'#5989d1','#192630':'#131d32',
    '#f9bb37':'#e3c474','#a5d3cf':'#619fa9','#fffbef':'#c0d6e1','#182637':'#b5ded2'};
  return svg.replace(/#[0-9a-f]{6}/gi,c=>press[c]||c);
}
