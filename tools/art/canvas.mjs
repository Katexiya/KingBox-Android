// KingBox scene primitives. All shapes are authored at 800 × 560.
// Files have no scripts, filters, fonts, raster fallbacks or external references.
export const paper='#fffbef';
export const ink='#182637';
export const round=n=>Math.round(n*10)/10;
export const times=(n,fn)=>Array.from({length:n},(_,i)=>fn(i)).join('');
export const paint=id=>'url(#'+id+')';
export function seed(n) {
  // Stable placement for printed textures, independent of device and DPR.
  return () => ((n = (Math.imul(n,1664525) + 1013904223) >>> 0) / 4294967296);
}
export function path(d, fill, attr='') {
  return `<path fill="${fill}" d="${d}"${attr ? ' '+attr : ''}/>`;
}
export function stroke(d, color, width=1,attr='') {
  return `<path d="${d}" fill="none" stroke="${color}" stroke-width="${width}"${attr ? ' '+attr : ''}/>`;
}
export function circle(x,y,r,color,attr='') {
  return `<circle cx="${x}" cy="${y}" r="${r}" fill="${color}"${attr ? ' '+attr : ''}/>`;
}
export function rect(x,y,w,h,color,r=0) {
  return `<rect x="${x}" y="${y}" width="${w}" height="${h}" fill="${color}"${r ? ` rx="${r}"` : ''}/>`;
}
export function group(content,transform='',alpha=1) {
  return `<g${transform ? ` transform="${transform}"` : ''}${alpha!==1 ? ` opacity="${alpha}"` : ''}>${content}</g>`;
}
export function grad(id,colors,x2=0,y2=1,x1=0,y1=0) {
  const stops=colors.map((s,i)=>{
    const [color, offset=i/(colors.length-1), opacity=1]=Array.isArray(s)?s:[s];
    return `<stop offset="${Math.round(offset*1000)/1000}" stop-color="${color}"${opacity!==1?` stop-opacity="${opacity}"`:''}/>`;
  });
  return `<linearGradient id="${id}" x1="${x1}" y1="${y1}" x2="${x2}" y2="${y2}">${stops.join('')}</linearGradient>`;
}
export function scene(defs,body) {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="800" height="560" viewBox="0 0 800 560" preserveAspectRatio="none">\n<defs>${defs}</defs>\n${body}\n</svg>\n`;
}
