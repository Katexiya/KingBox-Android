import {paper, ink, times, round, paint, path, stroke, circle, rect, group, grad, scene} from './canvas.mjs';

import {nightPress,sky as stars} from './night.mjs';

// Offset-print studies: a projector, a record, a folded arrow and a dial.
// Keep the registration lines fine and the silhouette legible at icon size.
const red='#ef5437', blue='#214aa3', black='#192630', yellow='#f9bb37', sky='#a5d3cf';
function radial(x,y,r1,r2,n,color,width=1) {
  return group(times(n,i=>stroke(`M0 ${-r1}V${-r2}`,color,width,`transform="rotate(${round(360*i/n)})"`)),`translate(${x} ${y})`);
}

function stripes(x,y,count,h,color,a) {
  return group(stroke(times(count,i=>`M${i*7} 0v${h}`),color,2),`translate(${x} ${y}) rotate(${a})`);
}

function spool(x,y,r,fill) {
  const windows=times(5,i=>circle(0,-32,13,paper,`transform="rotate(${i*72})"`));
  return group(circle(0,0,60,fill)+windows+circle(0,0,9,paper)+circle(0,0,4,black)+
    circle(0,0,54,'none',`stroke="${paper}" stroke-width=".9"`),`translate(${x} ${y}) scale(${round(r/60)})`);
}

function cinema() {
  const rays=path('M638 244L817 113V414L638 281Z',yellow)+path('M648 267L810 228V267Z',paper);
  const legs=stroke('M558 321L479 466M583 319L694 466M572 317V426',black,14);
  const projector=rect(480,206,171,117,blue,8)+rect(469,228,18,60,black,4)+
    rect(647,244,30,41,black)+path('M668 247L703 232V298L668 283Z',red)+
    rect(697,232,7,66,black)+rect(501,225,85,79,black,3)+
    path('M533 244L564 264L533 284Z',paper)+
    stroke('M599 236h34m-34 7h34m-34 7h34m-34 7h34',paper,3)+circle(619,286,12,red)+circle(619,286,4,black);
  return circle(601,241,144,sky)+stripes(332,266,14,114,blue,-25)+rays+
    stroke('M418 336H795M420 343H795',black,1.5)+legs+spool(533,158,60,red)+spool(647,166,48,black)+projector+
    stroke('M395 190L466 207M428 137L474 181M475 104L492 136',black,3)+
    path('M0 474L416 368L548 459L826 378V560H0Z',red);
}

function vinyl() {
  const disc=circle(0,0,130,black)+times(21,i=>circle(0,0,round(53+i*3.55),'none','stroke="#e7e2cf" stroke-opacity=".44" stroke-width="1.25"'))+
    path('M-101 -70A123 123 0 0 1 -37 -117L-14 -48A50 50 0 0 0 -41 -29ZM101 70A123 123 0 0 1 37 117L14 48A50 50 0 0 0 41 29Z','#fff','opacity=".16"')+
    circle(0,0,48,red)+circle(0,0,41,'none','stroke="#ffe4af" stroke-width="1"')+
    path('M-31 -14Q0 -51 31 -14Z',paper)+circle(0,0,7,paper)+circle(0,0,3,black);
  const sleeve=rect(-128,-118,256,236,blue)+circle(0,0,101,yellow)+
    path('M-128 0H128V118H-128Z',red)+stripes(-120,7,35,104,black,0);
  return group(sleeve,'translate(621 255) rotate(17)')+group(disc,'translate(564 242) rotate(-12)')+
    path('M721 127h47v50h-47Z',black)+circle(744,151,17,paper)+circle(744,151,11,red)+
    stroke('M744 149L709 261L662 291',paper,13)+stroke('M744 149L709 261L662 291',ink,3)+
    group(rect(-19,-8,38,16,paper,3)+rect(-24,-6,12,12,red),'translate(657 291) rotate(-32)')+
    stroke('M376 154h55m-70 9h70m-58 9h58m-79 9h79m-54 9h54',black,2)+
    path('M0 487L302 424L415 412Q536 380 661 444L820 382V560H0Z',sky);
}

function archive() {
  const grid=times(14,i=>stroke(`M421 ${144+i*14}h333M${443+i*21} 124v218`,ink,1));
  const box=path('M431 261L585 203L743 259L594 320Z',black)+
    path('M431 261L594 320V436L431 370Z',blue)+path('M594 320L743 259V369L594 436Z',red)+
    path('M431 261L594 320L541 375L378 306Z',sky)+path('M594 320L743 259L797 303L650 371Z',yellow);
  const arrow=path('M530 98H606V198H661L566 293L471 198H530Z',red)+
    path('M566 98H606V198H661L566 293Z','#bc3831')+
    path('M606 98L636 112V182L679 200L661 198H606Z',yellow)+
    path('M661 198L679 200L586 299L566 293Z',paper);
  return circle(681,191,97,'#60a79e')+group(grid,'',.18)+
    group(stripes(443,166,7,80,black,0),'',.96)+box+group(arrow,'rotate(13 566 250)')+
    stroke('M727 158l-35 44m60 -29 -32 43M441 392l-56 -17m49 28 -56 -17',black,3)+
    path('M0 490L206 437L547 403L676 465L800 419V560H0Z',ink);
}

function dial() {
  const sheets=times(7,i=>group(rect(-110,-110,220,220,[yellow,blue,paper,red][i%4])+
    stroke('M-109 -110H110V110H-110Z',black,1.6),`translate(${533+i*13} ${259-i*5}) rotate(${i*7-28})`));
  const clock=circle(609,226,119,ink)+circle(609,226,109,paper)+
    radial(609,226,93,101,60,black,1.7)+radial(609,226,80,102,12,black,5)+
    stroke('M556 184L609 226L655 149',black,11)+stroke('M557 203L684 262',red,3.6)+
    circle(609,226,12,red)+circle(609,226,4,paper);
  return circle(642,267,150,red)+stripes(359,145,12,155,blue,-7)+sheets+clock+
    stroke('M712 116H765M738 90v52',black,2.3)+
    path('M0 532L306 410L492 457L676 367L800 406V560H0Z',blue);
}

export function press(index,dark=false) {
  const base=['#f4e6cd','#f1d5be','#dce8df','#e1e1ef'][index];
  const defs=grad('field',dark?['#0f1928','#244360']:['#faf6ec',base],.86,.42,.1,.4);
  const marks=stroke('M388 104h20m-10 -10v20M759 368h20m-10 -10v20M411 370H766',ink,1);
  const print=[cinema,vinyl,archive,dial][index]();
  const svg=scene(defs,rect(0,0,800,560,paint('field'))+(dark?stars(index,false):'')+group(marks,'',.55)+print);
  return dark?nightPress(svg):svg;
}
