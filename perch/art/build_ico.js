async ({large,small,mini,sizes})=>{
 const bytes=arr=>{let s="";for(let i=0;i<arr.length;i+=8192)s+=String.fromCharCode(...arr.slice(i,i+8192));return btoa(s)};
 const buf=new ArrayBuffer(6+16*sizes.length),dv=new DataView(buf);
 dv.setUint16(2,1,true);dv.setUint16(4,sizes.length,true);
 const parts=[new Uint8Array(buf)];
 let offset=buf.byteLength;
 for(let i=0;i<sizes.length;i++){
  const size=sizes[i],png=size>=24&&size!==32;
  const src=(size<=20?mini:size<42?small:large).replace(/<svg[^>]+>/,s=>s.replace(/ (width|height)="[^"]*"/g,'').replace('<svg','<svg width="'+(size*4)+'" height="'+(size*4)+'"'));
  const im=new Image();im.src="data:image/svg+xml;charset=utf-8,"+encodeURIComponent(src);await im.decode();
  const canvas=document.createElement('canvas');canvas.width=canvas.height=size;
  const ctx=canvas.getContext('2d');ctx.imageSmoothingEnabled=true;ctx.imageSmoothingQuality='high';ctx.drawImage(im,0,0,size,size);
  const table=6+i*16;dv.setUint8(table,size%256);dv.setUint8(table+1,size%256);
  dv.setUint16(table+4,1,true);dv.setUint16(table+6,32,true);
  let chunk;
  if(png){
   chunk=new Uint8Array(await (await new Promise(r=>canvas.toBlob(r,'image/png'))).arrayBuffer());
  }else{
   const px=ctx.getImageData(0,0,size,size).data,stride=Math.ceil(size/32)*4;
   chunk=new Uint8Array(40+size*size*4+stride*size);
   const h=new DataView(chunk.buffer);h.setUint32(0,40,true);h.setInt32(4,size,true);h.setInt32(8,size*2,true);h.setUint16(12,1,true);h.setUint16(14,32,true);h.setUint32(20,4*size*size,true);
   for(let y=0;y<size;y++){
    for(let x=0;x<size;x++){
     const p=((size-1-y)*size+x)*4,b=40+(y*size+x)*4;
     chunk[b]=px[p+2];chunk[b+1]=px[p+1];chunk[b+2]=px[p];chunk[b+3]=px[p+3];
     if(px[p+3]===0)chunk[40+size*size*4+stride*y+(x>>3)]|=1<<(7-(x&7));
    }
   }
  }
  dv.setUint32(table+8,chunk.length,true);dv.setUint32(table+12,offset,true);
  offset+=chunk.length;parts.push(chunk);
 }
 return bytes(new Uint8Array(await new Blob(parts).arrayBuffer()));
}
