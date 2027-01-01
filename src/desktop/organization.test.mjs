import test from 'node:test';
import assert from 'node:assert/strict';
import {organize,treeFor,withinArea,page,revealItem,sidebarTitle} from '../ui/organization.js';
import {transitionFolders} from '../ui/panels.js';
import {referenceButton} from '../ui/content.js';
import {activitySummary,statusGroup,stage} from '../ui/graph.js';

test('sidebar titles hide generated handles without changing authored text or link targets',()=>{
  const program={id:'@31',kind:'program',title:'Python experiment @31',revision:2};
  assert.equal(sidebarTitle(program),'Python experiment');
  assert.equal(sidebarTitle({id:'@2',kind:'definition',title:'Lean declarations · @2'}),'Lean declarations');
  assert.equal(sidebarTitle({...program,title:'Comparison with @6'}),'Comparison with @6');
  const link=revision=>referenceButton({id:'@31',revision},program,'reference',null,sidebarTitle(program));
  assert.match(link(2),/Python experiment · r2/);
  assert.match(link(1),/Earlier revision · r1/);
  assert.doesNotMatch(link(1),/Python experiment/);
  assert.doesNotMatch(link(2).replace('data-id="@31"',''),/@31/);
  assert.match(link(1),/data-id="@31" data-revision="1"/);
});

test('folds keep their rows until the transition ends and survive a quick reversal',async()=>{
  let finish,insertions=0;
  const finished=new Promise(resolve=>{finish=resolve});
  const group={
    collapsed:true,
    classList:{toggle(name,value){assert.equal(name,'collapsed');group.collapsed=value}},
    insertAdjacentHTML(_,content){
      assert.equal(content,'rows');
      insertions++;
      button.nextElementSibling={parentElement:group,getAnimations:()=>[{finished}],
        remove(){button.nextElementSibling=null}};
    }
  };
  const button={dataset:{id:'area:packing'},parentElement:group,getAttribute:()=>String(!group.collapsed)};
  const root={querySelectorAll:()=>[button],getBoundingClientRect(){}};
  const toggle=open=>transitionFolders(root,new Set(['area:packing']),open,()=>'rows');
  await toggle(true);
  const branch=button.nextElementSibling;
  const closing=toggle(false);
  assert.equal(branch.inert,true);
  assert.equal(button.nextElementSibling,branch);
  await toggle(true);
  finish();
  await closing;
  assert.equal(insertions,1);
  assert.equal(button.nextElementSibling,branch);
  assert.equal(branch.inert,false);
  branch.getAnimations=()=>[]; // reduced motion
  await toggle(false);
  assert.equal(button.nextElementSibling,null);
});

test('area folders count direct records and descendants, with literal mathematical names',()=>{
  const rows=['Z/nZ','Graph Theory','Graph theory / Packing','Graph theory / Packing / Bounds',
    ' graph   theory  /   PACKING ','Graph theory II / Packing','Documents',''].map((area,i)=>
    ({id:'@'+i,area,kind:'document',agent:'lab / '+i}));
  const groups=organize(rows);
  assert.deepEqual(organize([...rows].reverse()),groups);
  const {byId,locations}=treeFor(groups);
  assert.equal(locations.size,rows.length);
  const parent=byId.get('area:graph theory');
  assert.equal(parent.count,4);
  assert.equal(parent.rows.length,1);
  assert.equal(parent.children.length,1);
  assert.equal(parent.children[0].count,3);
  assert.equal(parent.children[0].children[0].name,'Bounds');
  assert.equal(byId.get('area:z/nz').parent,undefined);
  assert.equal(byId.get('area:documents').count,1);
  assert.equal(byId.get('kind:document').count,1);
  assert.equal(rows.filter(i=>withinArea(i.area,' GRAPH  theory ')).length,4);
  assert.equal(rows.filter(i=>withinArea(i.area,'graph theory / Packing')).length,3);
  assert.ok(!withinArea('Z/nZ','Z'));
  assert.ok(withinArea('A%_ / B','a%_'));
  assert.equal(treeFor(organize(rows,'agent')).roots.length,8);
  assert.equal(organize([{id:'1'},{id:'2',agent:'undefined'}],'agent').length,2);
});

test('a deep link reveals its root, branch and record pages even among 10,000 records',()=>{
  const items=Array.from({length:10000},(_,i)=>({
    id:'@'+i,kind:'document',agent:'author '+(i%120),
    area:i<100?'Topic '+i:i<200?'Topic 99 / Case '+(i-100):'Topic 99 / Case 99'
  }));
  for(const view of ['area','agent']){
    const tree=treeFor(organize(items,view)),expanded=new Map(),pages=new Map();
    expanded.set('manual',true);
    assert.equal(tree.roots.reduce((sum,g)=>sum+g.count,0),items.length);
    for(const id of ['@9999','@5','@193','@9998']){
      revealItem(tree,id,expanded,pages);
      assert.ok(expanded.size<=3);
      assert.equal(expanded.get('manual'),true);
      const {node}=tree.locations.get(id);
      const part=page(node.rows,'rows:'+node.id,pages);
      assert.ok(part.rows.length<=32);
      assert.ok(part.rows.some(i=>i.id===id));
      for(let n=node;n;n=n.parent){
        assert.ok(expanded.get(n.id));
        const siblings=n.parent?.children??tree.roots;
        assert.ok(page(siblings,'groups:'+(n.parent?.id??''),pages,tree.folderSize).rows.includes(n));
      }
    }
  }
});

test('expanding a wide root page keeps subareas bounded and a deep selection visible',()=>{
  const rows=Array.from({length:2048},(_,i)=>({id:'@'+i,area:'Area '+(i%32)+' / Case '+Math.floor(i/32)}));
  const tree=treeFor(organize(rows)),pages=new Map();
  revealItem(tree,'@2047',new Map(),pages);
  const roots=page(tree.roots,'groups:',pages,tree.folderSize).rows;
  const children=roots.flatMap(root=>page(root.children,'groups:'+root.id,pages,tree.folderSize).rows);
  assert.ok(roots.length+children.length<=160);
  assert.ok(children.includes(tree.locations.get('@2047').node));
  assert.equal(treeFor(organize(rows.slice(0,32))).folderSize,32);
});

test('the last page clamps after a refresh, and long labels never become unbounded nesting',()=>{
  const pages=new Map([['events',1000]]);
  const rows=Array.from({length:73},(_,i)=>i);
  const last=page(rows,'events',pages,6);
  assert.deepEqual(last.rows,[72]);
  assert.equal(last.pager.number,12);
  assert.equal(last.total,73);
  assert.deepEqual(page(rows.slice(0,4),'events',pages,6),{rows:[0,1,2,3],total:4,pager:null});
  assert.deepEqual(page([],'events',pages).rows,[]);
  const area='A / '.repeat(1000)+'B';
  const tree=treeFor(organize([{id:'@1',area,kind:'document'}]));
  assert.ok(tree.byId.size<=6);
  assert.equal(tree.locations.get('@1').node.path,area);
});

test('the open statement picker keeps its order as authors edit and add questions',()=>{
  const questions=['@10','@2','@8'].map(id=>({id,kind:'statement',status:'open'}));
  const order=rows=>activitySummary(rows).open.map(row=>row.id);
  assert.deepEqual(order(questions),['@2','@8','@10']);
  assert.deepEqual(order([{...questions[0],id:'@11'},...questions.reverse()]),['@2','@8','@10','@11']);
});

test('open questions, earlier checks and experiments do not inflate alerts or proof totals',()=>{
  const open={kind:'statement',status:'open'},broken={...open,validation:'repair'};
  const stale={status:'checked',stale:true},running={status:'pending'},warning={status:'finished',warning:true};
  const earlier={status:'unchecked',previouslyChecked:true};
  const result=activitySummary([{...open,isRoot:true},open,broken,stale,running,warning,earlier,
    {status:'conditional'},{status:'replayed'},{status:'finished'}]);
  assert.equal(stage(broken),'repair');
  assert.equal(statusGroup(earlier),'Earlier checks');
  assert.deepEqual(result.attention,[broken,stale,warning]);
  assert.deepEqual(result.open,[open]);
  assert.deepEqual(result.running,[running]);
  assert.equal(result.checked,1);
});
