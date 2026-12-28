export const esc=value=>String(value??'').replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));

// Tokenize the source once. Record references navigate within this snapshot
// only. Keep powers like x**2 and identifiers like x_n intact.
function inline(line,byId){
  const tokens=/`([^`]+)`|\$[^$]*\$|(?<![\p{ID_Continue}*])\*\*(?!\s)([^*]+)(?<!\s)\*\*(?![\p{ID_Continue}*])|(?<![\p{ID_Continue}@])@[1-9]\d*(?![\p{ID_Continue}@])/gu;
  let html='',last=0;
  for(const match of line.matchAll(tokens)){
    const [raw,code,bold]=match;
    html+=esc(line.slice(last,match.index));
    if(code)html+='<code>'+esc(code)+'</code>';
    else if(bold)html+='<strong>'+esc(bold)+'</strong>';
    else if(raw.startsWith('@')&&byId?.has(raw)){
      const title=byId.get(raw).title;
      const label='Open '+raw+(title?' · '+String(title).slice(0,140):'');
      html+='<button type="button" class="record-ref" data-act="inspect" data-id="'+raw+
        '" aria-label="'+esc(label)+'" title="'+esc(label)+'">'+raw+'</button>';
    }else html+=esc(raw);
    last=match.index+raw.length;
  }
  return html+esc(line.slice(last));
}

// A deliberately small prose format. No raw markup, external links or embeds.
export function prose(text,byId){
  const source=String(text??'').replace(/\r\n?/g,'\n');
  if(source.length>180000)return '<div class="prose"><p>'+esc(source)+'</p></div>';
  const lines=source.split('\n'),blocks=[];
  let group='',rows=[];
  function flush(){
    if(rows.length)blocks.push('<'+group+'>'+rows.join('\n')+'</'+group+'>');
    rows=[];
  }
  for(let i=0;i<lines.length;i++){
    const line=lines[i],trim=line.trim();
    if(!trim){flush();continue}
    if(trim.startsWith('```')||trim==='$$'||trim==='\\['){
      flush();
      const code=trim.startsWith('```'),end=code?'```':trim==='$$'?'$$':'\\]';
      const start=code?i+1:i;
      while(++i<lines.length&&lines[i].trim()!==end){}
      const body=esc(lines.slice(start,code?i:i+1).join('\n'));
      blocks.push(code?'<pre>'+body+'</pre>':'<p>'+body+'</p>');
      continue;
    }
    const marker=/^(#{1,3}|[-*]|\d{1,9}[.)])[ \t]+/.exec(line);
    const prefix=marker?.[1],body=inline(line.slice(marker?.[0].length??0),byId);
    if(prefix?.startsWith('#')){
      flush();
      blocks.push(prefix==='###'?'<h3>'+body+'</h3>':'<h2>'+body+'</h2>');
      continue;
    }
    const next=!prefix?'p':prefix.length===1?'ul':'ol';
    if(group!==next)flush();
    group=next;
    // Preserve the agent's numbering, including omitted cases.
    const value=next==='ol'?' value="'+prefix.slice(0,-1)+'"':'';
    rows.push(next==='p'?body:'<li'+value+'>'+body+'</li>');
  }
  flush();
  return '<div class="prose">'+blocks.join('')+'</div>';
}

// Search the original strings, then escape both the matches and their context.
// Only render a short excerpt for a hit in the body or execution output.
export function searchFor(query){
  const text=query.trim();
  const pattern=text&&new RegExp(text.replace(/[.*+?^${}()|[\]\\]/g,'\\$&'),'giu');
  function mark(value){
    if(!pattern)return esc(value);
    let html='',last=0;
    for(const m of value.matchAll(pattern)){
      html+=esc(value.slice(last,m.index))+'<mark>'+esc(m[0])+'</mark>';
      last=m.index+m[0].length;
    }
    return html+esc(value.slice(last));
  }
  return (name,meta,...fields)=>{
    let excerpt='';
    if(text&&name.search(pattern)<0&&meta.search(pattern)<0){
      for(const field of fields){
        if(!field)continue;
        const value=String(field),at=value.search(pattern);
        if(at<0)continue;
        const start=Math.max(0,at-34),end=at+text.length+46;
        excerpt=(start?'…':'')+mark(value.slice(start,end))+(end<value.length?'…':'');
        break;
      }
      if(!excerpt)return;
    }
    return {title:mark(name),description:mark(meta),excerpt};
  };
}

const keywords=new Set(('example theorem lemma def open section namespace end variable variables import inductive abbrev where let in if then else have show by from return for while as with match fun do instance structure class private noncomputable protected axiom opaque deriving syntax macro mutual partial '+
  'and or not is pass yield lambda elif except finally try raise break continue assert async await const var export default new of throw catch function switch case extends type fi done echo local foreach param').split(' '));
const types=new Set('Nat Real Int Fin Prop Bool True False Type List Set String Option Array Sort Unit None true false null undefined int str float bool range print len Math console'.split(' '));
const tactics=new Set('intro intros exact skip decide native_decide simp simpa simp_all omega apply cases refine constructor rfl rw rwa linarith nlinarith norm_num rcases induction assumption trivial ring ring_nf aesop unfold obtain use ext split calc specialize contradiction by_cases by_contra push_neg change convert congr field_simp positivity exact_mod_cast gcongr grind sorry'.split(' '));
const rustKeywords=new Set('fn mod impl pub self Self super crate mut ref enum trait type struct extern dyn unsafe move where loop break continue use'.split(' '));

// Keep block comment depth across lines, including Lean's nested comments.
// Never run syntax or search substitutions over emitted HTML.
export function highlighter(kind){
  const lean=kind==='lean'||kind==='draft',js=kind==='javascript'||kind==='rust';
  if(!lean&&!js&&!['python','shell'].includes(kind))return esc;
  const common=/"(?:[^"\\]|\\.)*"?|'(?:[^'\\]|\\.)*'?|\p{ID_Start}[\p{ID_Continue}']*|\d+(?:\.\d+)?|:=|=>|->|[→←↔∀∃∧∨¬≠≤≥∈ℕℤℚℝℂ]/u;
  const token=new RegExp((lean?/--.*|\/-/:js?/\/\/.*|\/\*|`(?:[^`\\]|\\.)*`?/:/#.*/).source+'|'+common.source,'gu');
  const comment=lean?/\/-|-\//g:/\*\//g;
  let depth=0;
  return line=>{
    let html='',i=0;
    const span=(style,value)=>'<span class="'+style+'">'+esc(value)+'</span>';
    while(i<line.length){
      if(depth){
        comment.lastIndex=i;
        const end=comment.exec(line);
        const stop=end?comment.lastIndex:line.length;
        html+=span('comment',line.slice(i,stop));
        if(end)depth+=end[0]==='/-'?1:-1;
        i=stop;
        continue;
      }
      token.lastIndex=i;
      const m=token.exec(line);
      if(!m)break;
      const word=m[0];
      html+=esc(line.slice(i,m.index));
      i=token.lastIndex;
      if(word==='/-'||word==='/*')depth++;
      const style=depth||/^(--|\/\/|#)/.test(word)?'comment':/^["'`]/.test(word)?'string':
        /^\d/.test(word)?'number':types.has(word)||/^[ℕℤℚℝℂ]$/.test(word)?'type':
        lean&&tactics.has(word)?'tactic':keywords.has(word)||kind==='rust'&&rustKeywords.has(word)?'keyword':/^\p{ID_Start}/u.test(word)?'':'operator';
      html+=style?span(style,word):esc(word);
    }
    return html+esc(line.slice(i));
  };
}
