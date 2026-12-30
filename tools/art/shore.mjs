import {paper, times, round, seed, paint, path, stroke, circle, rect, group, grad, scene} from './canvas.mjs';

import {sky,beams,beacon,aurora,trainLights,lanterns,nightInk} from './night.mjs';

// Four small landscape prints. The left half is kept quiet for live titles.
function gull(x,y,r,a=0) {
  return group(path('M-22 -4 Q-7 -5 0 3Q9 -7 23 -6Q9 -4 0 7Q-7 0 -22 -4','#294155'),`translate(${x} ${y}) rotate(${a}) scale(${r})`);
}

function pine(x,y,s,color) {
  return group(path('M-1 6V-6L-19 -1L-9 -14L-16 -11L-7 -23L-13 -20L-5 -32L-10 -29L-4 -41L-7 -40L0 -61L8 -39L5 -40L11 -28L6 -30L14 -18L9 -21L17 -11L11 -12L19 -2L2 -6V6Z',color),`translate(${x} ${y}) scale(${s})`);
}

function shimmer(x,y,n,w,color,seedValue) {
  const r=seed(seedValue);
  const d=times(n,i=>{
    const width=round(3+r()*w*.6);
    const xx=round(x-width/2+(r()-.5)*w*(.24+1.55*i/n));
    return `M${xx} ${round(y+i*3.1)}h${width}`;
  });
  return group(stroke(d,color,1.8),'',.8);
}

function coast(dark) {
  const blue='#18455b',light='#f9f1d6',signal='#dc5e45';
  const defs=dark ? beams+grad('sky',['#0f233e',['#265882',.41],'#8dcacc'])+grad('water',['#256080','#123859','#0d2139']) : grad('sky',['#c5e4f0',['#fdf2d8',.55],'#fadabe'])+
    grad('water',['#77b8c3','#28768b','#18465b'])+grad('sun',['#ff9759','#ffc47e']);
  const clouds=path('M373 214h251l-58 -5 -56 1 -45 -4 -80 6ZM495 159h281l-54 -5 -51 1 -38 -5 -40 5 -63 1Z',light);
  const lighthouse=rect(582,265,87,10,light)+rect(590,238,53,29,light)+
    path('M584 239l9 -10h46l11 10Z',signal)+rect(594,247,7,13,blue)+rect(606,247,7,13,blue)+
    path('M616 264L626 161H652L661 264Z',light)+
    path('M648 161L651 161L661 264H645Z','#c7dcd9')+
    path('M623 192H655L657 212H621Z',signal)+rect(634,240,8,24,blue)+
    rect(637,222,4,7,blue)+rect(637,174,4,7,blue)+
    path('M620 161H658L654 166H624Z',blue)+rect(628,139,22,20,blue)+rect(632,141,14,13,'#ffd48a')+
    stroke('M639 115v24M619 161v-10h40v10m-36 0v-10m32 0v-10M639 141v15',blue,1.7)+
    path('M622 139L639 126L656 139Z',signal)+circle(639,125,2.4,signal);
  const water=rect(0,288,800,272,paint('water'))+
    shimmer(526,290,46,107,'#fff0c4',12)+shimmer(285,307,25,250,'#aadcd8',52)+
    path('M456 285l-33 1 31 -37Z',paper)+path('M461 286l-2 -28 17 28Z',signal)+
    path('M419 290h61l-10 5h-42Z',blue)+stroke('M420 298h78m-56 4h51',paper,1.6);
  const capes=path('M0 272L77 278L139 269L191 281L272 283L342 270L361 273L393 261L430 267L487 287H0Z','#a6c4c6')+
    path('M800 220L772 228L749 231L723 249L686 258L663 277L568 289H800Z','#789fa9');
  const land=path('M500 333L521 313L553 300L574 270L605 256L672 267L718 249L751 267L800 264V395Z',blue)+
    path('M506 329L542 314L555 295L573 269L608 258L678 267L735 251L748 257L688 282L620 276L600 294L567 300L552 317Z','#70978a')+
    path('M519 332l20 -9 5 6 26 -12 3 8 39 -11 -14 23 74 -5 27 -28 40 -5 61 -31v168L581 381Z','#1a5667')+
    stroke('M480 334l65 -1 -43 4 90 5 -20 5 62 4 -9 5 56 5M580 325l55 -7m45 -6 52 -7','#e9e8cf',2.3)+
    path('M0 358L34 351L56 367L103 359L154 373L167 389L217 399L236 419L297 431L315 450L550 480L646 431L715 415L755 371L800 353V560H0Z',blue);
  return scene(defs,rect(0,0,800,560,paint('sky'))+(dark?sky(0):circle(538,216,68,paint('sun'))+clouds)+capes+water+
    pine(701,273,.91,blue)+pine(724,273,.63,blue)+pine(747,279,1.22,blue)+pine(782,283,.87,blue)+
    lighthouse+land+(dark?beacon:gull(431,180,.74,9)+gull(472,154,.52,-13)+gull(403,141,.38,6)+gull(770,187,.45,-6)));
}

function peak(dark) {
  const defs=dark ? beams+grad('sky',['#171d47','#31688a','#81e5e1'])+grad('water',['#4d79a6','#0e3345','#17243c'])+grad('rock',['#538baf','#2b5873']) : grad('sky',['#dcd7ed',['#ffe4d5',.50],'#e8abc0'])+grad('water',['#edb9bb','#9989b2','#55678d'])+
    grad('rock',['#686797','#8898bf']);
  const sun=dark?aurora+sky(1):circle(676,194,76,'#fc866d');
  const peak=path('M250 293L407 239L478 202L535 162L551 160L562 150L581 154L605 149L620 165L635 175L654 195L729 234L800 261V308Z',paint('rock'))+
    path('M380 292L515 216L575 180L566 209L600 178L634 188L596 191L583 213L650 246L661 261L738 272L791 297Z','#505789')+
    path('M450 219L490 196L535 162L550 160L562 150L581 154L605 149L621 165L635 175L653 195L698 218L628 194L613 181L622 199L589 174L577 188L576 176L554 196L563 176L528 208L537 185L507 203L514 193Z',paper)+
    path('M605 149l30 26 19 21 -49 -26 -24 9Z','#f7cbcb')+
    path('M0 276L198 270Q316 242 359 270L440 281L522 261L555 267L679 244L706 250L800 224V296H0Z','#9895b3')+
    path('M0 306V297L206 281L291 293L415 290L453 279L573 287L666 273L718 253L800 264V306Z','#656d96');
  const lake=rect(0,302,800,258,paint('water'))+
    group(path('M362 302L493 353L528 348L562 379L603 379L663 335L768 302Z','#8b7da4'),'',.35)+
    shimmer(661,304,52,146,'#ffe6ca',33)+shimmer(383,316,28,211,'#edd4cd',81);
  const bank=path('M415 366L500 358L529 347L547 341L623 348L656 337L719 344L777 328L800 319V390Z','#4c517e')+
    path('M0 376Q110 342 226 407T542 414Q699 365 800 391V560H0Z','#2c3a60');
  const sail=path('M456 338Q479 316 488 282L488 338Z',paper)+path('M491 335v-34l13 34Z','#ffdaaa')+
    path('M450 339H509L500 344H460Z','#3e456b')+stroke('M452 347h63m-33 5h21','#ffe8db',1.4);
  const r=seed(42);
  const forest=times(19,i=>pine(679+i*7,353-round(i*.7),round(.45+r()*.79+i*.025),'#424467'));
  return scene(defs,rect(0,0,800,560,paint('sky'))+sun+peak+lake+bank+forest+sail+
    pine(752,397,3,'#2c3458')+pine(798,409,4.15,'#2c3458')+pine(707,412,1.75,'#2c3458')+
    (dark?'':gull(387,185,.52,5)+gull(422,158,.6,-16)+gull(402,135,.32,-12)));
}

function valley(dark) {
  const night='#24434c',stone='#566f67';
  const defs=dark ? beams+grad('sky',['#101c39','#447d91','#63859a'])+grad('mist',['#3d7083','#458493'])+grad('ravine',['#183c4a','#152439']) : grad('sky',['#cfe7db',['#faf5ce',.53],'#cbe1ae'])+grad('mist',['#83ad93','#d2dcaa'])+
    grad('ravine',['#839e74','#49675a']);
  const hills=path('M0 312L172 266L324 285L423 246L478 212L535 224L615 184L698 214L800 153V417H0Z',paint('mist'))+
    path('M0 335L187 313L352 329L455 259L543 288L563 268L628 239L678 246L800 192V406H0Z','#719683')+
    path('M0 382L283 348Q389 297 451 303T588 328L724 281L800 258V560H0Z',paint('ravine'));
  const arch=times(5,i=>{
    const x=374+83*i;
    return `M${x} 424v-83a34 34 0 0 1 68 0v83Z`;
  });
  const bridge=path('M347 282H800V424H347Z'+arch,stone,'fill-rule="evenodd"')+
    times(5,i=>stroke(`M${370+83*i} 381v-40a38 38 0 1 1 76 0v42`,'#dec9a2',6))+
    stroke('M347 281H800',night,8)+stroke('M348 289H800','#f9d9a9',4);
  const cab=rect(0,1,110,35,'#cf4a30',5)+path('M0 4Q3 -2 15 -2H94Q110 -2 110 4Z',night)+
    rect(1,8,108,18,paper)+times(6,i=>rect(6+17*i,10,13,13,night,2))+
    rect(7,36,96,5,night,2)+stroke('M2 31H108','#f8a249',2);
  const express=group(cab,'translate(679 236)')+group(cab,'translate(565 236)')+
    group(path('M0 36L5 15L12 2Q14 -1 19 -1H103Q110 0 110 7V36Z','#cf4a30')+
      rect(13,35,87,6,night)+path('M10 6H110V24H4Z',paper)+path('M11 8H31V21H6Z',night)+
      rect(35,8,13,13,night)+rect(58,8,21,13,night)+rect(82,8,21,13,night)+
      circle(7,29,4,'#ffd078')+path('M14 0H107V5H11Z',night)+stroke('M24 31h85','#fbaf67',2)+
      stroke('M60 0L47 -15L71 -25M61 -25H83',night,2),'translate(451 236)');
  const wires=stroke('M322 208Q437 218 597 209T800 205M406 175V341M682 174V302M397 192H446M673 192H722M406 206l33 -14M682 206l33 -14',night,2.2);
  const r=seed(181);
  const ridge=path('M0 408L134 355L205 363L227 348L282 365L337 306L376 319L463 370L491 407L574 441L678 376L800 292V560H0Z',night)+
    times(32,i=>pine(235+i*8,365+round(Math.abs(i-14)*3),round(.42+r()*1.28),night))+
    times(17,i=>pine(655+i*10,397-i*4,round(.9+r()*1.9),night));
  return scene(defs,rect(0,0,800,560,paint('sky'))+(dark?sky(2):circle(562,192,72,'#f5c563')+
    path('M381 163H570L532 158L482 159L461 156Z M622 126H789L706 120Z',paper))+hills+bridge+wires+express+ridge+
    (dark?trainLights:gull(481,123,.43,-11)+gull(437,144,.52,3)));
}

function evening(dark) {
  const plum='#523846',roof='#482e42',body='#b65536';
  const defs=dark ? grad('sky',['#171b3e',['#635883',.4],'#c18493'])+grad('lagoon',['#535883','#343c62','#142141']) : grad('sky',['#f8e6ce',['#ffcca0',.56],'#f9af85'])+grad('lagoon',['#ffc089','#c16d67','#663d57']);
  const ridge=path('M0 266L198 270L380 231L467 252L522 246L607 214L711 221L800 193V340H0Z','#e2997b')+
    path('M0 316L172 273L307 277L413 270L458 284L589 260L688 267L800 241V336H0Z','#c67865')+
    path('M0 303H97L112 285L255 281L270 301L406 297L440 286L453 288L460 279L547 270L641 286L683 256L800 235V338H0Z','#965a61');
  const tower=stroke('M0 -100V47',roof,3)+times(4,i=>circle(0,-92+8*i,1.8+.25*i,roof))+
    times(4,i=>{
      const w=34+10*i;
      return group(rect(-w*.57,5,w*1.14,39,body)+
        rect(-w*.5,10,w,19,'#f2a661')+
        times(5,j=>rect(round(-w*.49+j*w*.21),10,round(w*.13),19,plum))+
        path(`M${-w} 4Q-26 0 -5 -20H5Q26 0 ${w} 4L${w+8} 1L${w-4} 12H${4-w}L${-w-8} 1Z`,roof)+
        stroke(`M${-w} 5H${w}`,'#fcb775',1.6)+rect(-w*.72,26,w*1.44,4,roof),`translate(0 ${i*34-42})`);
    });
  const line=path('M385 310Q430 296 458 300L502 293L515 280L530 285L550 259L577 261L599 250L673 257L719 244L800 211V350Z',plum)+
    times(9,i=>pine(674+i*17,270-i*3,round(.59+i*.11),plum));
  const water=rect(0,313,800,247,paint('lagoon'))+shimmer(518,314,38,142,'#ffe4ac',32)+shimmer(200,321,19,262,'#fad4b4',123);
  const boat=group(path('M0 0Q30 6 84 -2L74 6L10 8Z',plum)+rect(20,-10,32,13,plum)+
    path('M15 -9L24 -17H48L56 -11Z',roof)+circle(65,-13,3.5,plum)+stroke('M65 2v-12m-5 6 14 -9m-4 3 13 20',plum,2.8),'translate(410 337)');
  const quay=path('M0 390L215 355L370 420L505 459L597 386L631 358L661 372L678 395L724 378L762 360L800 337V560H0Z',plum)+
    path('M596 386Q742 290 820 301V329Q720 313 598 406Z',roof)+
    stroke('M594 365Q739 273 820 282M620 345v31M645 332v30M670 319v27M696 309v26M722 299v26M752 290v25M782 284v27',roof,3);
  return scene(defs,rect(0,0,800,560,paint('sky'))+(dark?sky(3):circle(534,209,73,'#ee6f49')+
    path('M333 221H585L527 217L498 218L453 214L403 220Z M500 170H715L670 165L607 166Z','#ffd2a3'))+
    ridge+group(tower,'translate(645 211)')+line+water+boat+quay+(dark?lanterns:gull(420,178,.54,6)+gull(473,136,.43,-16)+gull(444,146,.31,9)));
}

export function shore(index,dark=false) {
  const svg=[coast,peak,valley,evening][index](dark);
  return dark?nightInk(svg):svg;
}
