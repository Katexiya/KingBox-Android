// Run node tools/draw-scenes.mjs after editing tools/art. Pass --check in CI.
import { readFileSync,writeFileSync,mkdirSync } from 'node:fs';
import { shore } from './art/shore.mjs';
import { press } from './art/press.mjs';
import { silk } from './art/silk.mjs';

const target=new URL('../app/src/main/assets/web/art/',import.meta.url);
const sections=['video','music','tasks','history'];
const check=process.argv.includes('--check');
if (!check) mkdirSync(target,{recursive:true});
for(const [name,make] of Object.entries({shore,press,silk})){
  for(const dark of [false,true]) sections.forEach((page,index)=>{
    const output=new URL(name+(dark?'-night-':'-')+page+'.svg',target);
    const svg=make(index,dark);
    if (!svg.endsWith('</svg>\n') || /NaN|undefined|<script|<image|href=|<foreignObject/i.test(svg)) {
      throw Error('Invalid scene '+output.pathname);
    }
    if (check) {
      if (readFileSync(output,'utf8').replaceAll('\r\n','\n')!==svg) throw Error('Stale scene '+output.pathname);
    } else writeFileSync(output,svg);
  });
  console.log(name,2*sections.length,check?'verified':'drawn');
}
