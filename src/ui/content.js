import {Marked,renderToString} from './typeset.js';

export const esc=value=>String(value??'').replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));

export function button(action,caption,label,kind='plain',id='',revision){
  const pin=revision?` data-revision="${esc(revision)}"`:'';
  return `<button type="button" class="${kind}" data-act="${action}" data-id="${esc(id)}"${pin} title="${esc(label)}" aria-label="${esc(label)}">${caption}</button>`;
}

// Only the saved revision can name the evidence. A later head may have
// a different title, kind or claim even when it shares the same ID.
export function referenceButton({id,revision},head,kind,caption,sidebarTitle){
  const current=!revision||revision===head?.revision;
  const name=current&&(sidebarTitle||head?.title)||(head?.isRoot?'Objective':sidebarTitle?'Earlier revision':id);
  const label=['Open '+(sidebarTitle?name:id),revision&&'Revision '+revision,!sidebarTitle&&current&&head?.title?.slice(0,140),
    !current&&head&&'Current revision '+head.revision].filter(Boolean).join(' · ');
  const body=caption?caption(esc(name),current):esc(name)+(revision?' · r'+esc(revision):'');
  return button(revision?'pinned':'inspect',body,label,kind,id,revision);
}

// Math must be tokenized before Markdown can consume its backslashes,
// exponents, alignment rows or references. Code spans and fences stay literal.
const display=/^ {0,3}(?:\$\$([\s\S]+?)\$\$|\\\[([\s\S]+?)\\\])[ \t]*(?:\n|$)/;
const inline=/^(?:\$\$([\s\S]+?)\$\$|\\\[([\s\S]+?)\\\]|\\\(([\s\S]+?)\\\)|\$(?![\s$])((?:\\[^\n]|[^\\$\n])+?)(?<!\s)\$(?!\d))/;
function formula(source,pattern){
  const m=pattern.exec(source);
  if(m)return {type:'formula',raw:m[0],text:m.slice(1).find(Boolean).trim(),display:!!(m[1]||m[2])};
}
const markdown=new Marked({extensions:[
  {name:'display',level:'block',start:s=>s.search(/(?:^|\n) {0,3}(?:\$\$|\\\[)/),
    tokenizer:s=>formula(s,display)},
  {name:'formula',level:'inline',start:s=>s.search(/\$|\\[[(]/),
    tokenizer(s,tokens){
      // x**2 and a*b are common in math notes.
      if(s[0]==='*'&&/[\p{ID_Continue})\]]$/u.test(tokens.at(-1)?.raw||'')){
        const raw=s.startsWith('**')?'**':'*';
        return {type:'text',raw,text:raw};
      }
      return formula(s,inline);
    }}
]});

function typeset({text,display,raw}){
  try{
    if(text&&text.length<=6000){
      const markup=renderToString(text,{output:'mathml',displayMode:display,trust:false,
        throwOnError:true,strict:'ignore',maxExpand:500,maxSize:12});
      return display?'<span class="equation">'+markup+'</span>':markup;
    }
  }catch{
    // A partial or unsupported expression must not hide the surrounding note.
  }
  return '<code class="formula-source">'+esc(raw.trim())+'</code>';
}

// Only emit our own elements. Source HTML, links and images are inert text.
// Never substitute record buttons into an expression, code or generated HTML.
function renderTokens(tokens,reference=esc){
  const render=rows=>renderTokens(rows,reference);
  const cell=(tag,c)=>'<'+tag+'>'+render(c.tokens)+'</'+tag+'>';
  return tokens.map((t,i)=>{
    switch(t.type){
      case 'space':case 'def':return '';
      case 'formula':return typeset(t);
      case 'text':return t.tokens?render(t.tokens):reference(t.text);
      case 'escape':return esc(t.text);
      case 'br':return '<br>';
      case 'hr':return '<hr>';
      case 'checkbox':return t.checked?'☑ ':'☐ ';
      case 'codespan':return '<code>'+esc(t.text)+'</code>';
      case 'code':return '<pre>'+esc(t.text)+'</pre>';
      case 'heading':return cell(t.depth<=2?'h2':'h3',t);
      case 'paragraph':return cell('p',t);
      case 'em':case 'strong':case 'del':case 'blockquote':return cell(t.type,t);
      case 'list':{
        const tag=t.ordered?'ol':'ul';
        // Markdown treats a switch from "1." to "2)" as a new list.
        // Keep neighboring cases together and preserve skipped numbers.
        const same=other=>other?.type==='list'&&other.ordered===t.ordered;
        const rows=t.items.map(item=>{
          const number=t.ordered&&/^\s*(\d{1,9})/.exec(item.raw)?.[1];
          return '<li'+(number?' value="'+number+'"':'')+'>'+render(item.tokens)+'</li>';
        }).join('\n');
        return (same(tokens[i-1])?'\n':'<'+tag+'>')+rows+(same(tokens[i+1])?'':'</'+tag+'>');
      }
      case 'table':{
        const row=(tag,cells)=>'<tr>'+cells.map(c=>cell(tag,c)).join('')+'</tr>';
        return '<div class="table-scroll"><table><thead>'+row('th',t.header)+'</thead><tbody>'+
          t.rows.map(cells=>row('td',cells)).join('')+'</tbody></table></div>';
      }
      default:return esc(t.raw);
    }
  }).join('');
}

export function headingText(text){
  if(text.length>2000)return esc(text);
  try{return renderTokens(markdown.Lexer.lexInline(text.replace(/^#{1,6}\s+/,''),markdown.defaults))}
  catch{return esc(text)}
}

export function prose(text,byId,links=[],title=''){
  const source=String(text??'').replace(/\r\n?/g,'\n');
  const plain=()=>'<div class="prose"><p>'+esc(source)+'</p></div>';
  if(source.length>180000)return plain();
  // Prefer the material pin over a newer background citation.
  const pins=new Map();
  for(const link of links)if(link.rel!=='related'||!pins.has(link.id))pins.set(link.id,link);
  const reference=s=>esc(s).replace(/(?<![\p{ID_Continue}@])@[1-9]\d*(?![\p{ID_Continue}@])/gu,id=>
    byId?.has(id)?referenceButton(pins.get(id)??{id},byId.get(id),'record-ref',()=>id):id);
  try{
    const tokens=markdown.lexer(source);
    const first=tokens[0];
    if(first?.type==='heading'&&first.text===title.replace(/^#{1,6}\s+/,''))tokens.shift();
    return '<div class="prose">'+renderTokens(tokens,reference)+'</div>';
  }catch{return plain()}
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
  const lean=kind==='lean',js=kind==='javascript'||kind==='rust';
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
