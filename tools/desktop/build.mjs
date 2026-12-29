import {build} from 'esbuild';
import {readFile,writeFile} from 'node:fs/promises';

const dest='../../src/ui/';
await build({
  entryPoints:['controls.jsx','typeset.js'],bundle:true,minify:true,format:'esm',platform:'browser',
  jsx:'automatic',target:'chrome115',outdir:dest,legalComments:'none',
  banner:{js:'// Built with npm run build in tools/desktop. See third-party.txt for licenses.'}
});
const licenses=[];
for(const name of ['@moerat/liquid-glass','react','react-dom','scheduler','marked','katex']){
  const dir='node_modules/'+name+'/';
  const {version}=JSON.parse(await readFile(dir+'package.json','utf8'));
  licenses.push(name+' '+version+'\n\n'+(await readFile(dir+'LICENSE','utf8')).trim());
}
await writeFile(dest+'third-party.txt',licenses.join('\n\n')+'\n');
