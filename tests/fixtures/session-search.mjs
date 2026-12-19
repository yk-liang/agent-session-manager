export function installSessionSearchFixture() {
  const meta=(id,project,title)=>({sessionId:id,projectDir:project,title,cwd:`/tmp/${project.slice(1)}`,model:'auto',firstTs:null,lastTs:null,realUserCount:1,assistantTextCount:1,userCount:1,assistantCount:1,sizeBytes:2048,hasTranscript:true});
  const a=meta('aaaa','-one','普通标题甲'),b=meta('bbbb','-two','普通标题乙'),c=meta('cccc','-one','目标针·标题匹配'),d=meta('dddd','-codex','另一 Agent 的记录');
  const filler=Array.from({length:80},(_,i)=>({type:'assistant',uuid:`filler-${i}`,message:{content:`前面的消息 ${i}\n`+'用于滚动定位的正文\n'.repeat(8)}}));
  const messages={
    aaaa:[...filler,{type:'user',uuid:'hit-aaaa',message:{content:'这里只在用户正文里出现 目标针 😀，标题没有这个词。'}},{type:'assistant',uuid:'hidden',message:{content:[{type:'thinking',thinking:'隐藏思考词'},{type:'tool_use',id:'tool',input:{text:'工具日志词'}}]}}],
    bbbb:[{type:'assistant',uuid:'hit-bbbb',message:{content:[
      {type:'text',text:'助手正文包含 目标针目标针，也有 新查询。'},
      {type:'text',text:'另一个文本块的目标针'},
    ]}},...filler,{type:'user',message:{content:'最后一个目标针'}}],
    cccc:[{type:'user',uuid:'no-hit',message:{content:'只有标题匹配，正文不匹配。'}},
      {type:'assistant',message:{content:'[Redis](https://redis.io/) 和 **Redis**\n\n```js\n'+' '.repeat(200)+'redis()\n```'}},
      {type:'assistant',uuid:'long',message:{content:'第一个长文本'+ '占位'.repeat(4000) +'第二个长文本'+ '占位'.repeat(4000) + '第三个长文本'}},
      {type:'assistant',message:{content:'密'.repeat(230)}}],
    dddd:[{type:'user',uuid:'another-hit',message:{content:'目标针是另一个问题。'}},{type:'assistant',message:{content:'这是另一 Agent 的目标针正文。'}}],
  };
  const agents=[{id:'qoder',displayName:'Qoder',installed:true,supportsFork:true,dataDir:'/tmp/qoder',deletePolicy:'trash'},{id:'codex',displayName:'Codex',installed:true,supportsFork:false,dataDir:'/tmp/codex',deletePolicy:'trash'}];
  const records={qoder:[a,b,c],codex:[d]};
  const state={calls:[],hold:false,pending:[],fail:false,moveMessage:false};
  state.appendLong = () => { messages.cccc[2].message.content += '追加内容'; };
  state.insertLong = () => {
    messages.cccc.splice(2, 0, {type:'assistant',uuid:'inserted-long',message:{content:'新消息开头'+'新'.repeat(8200)+'新消息末尾'}});
  };
  state.shortenLong = () => { messages.cccc[2].message.content = '截短的消息' + '短'.repeat(3800); };
  window.__SEARCH_TEST__=state;
  let callbacks=0;
  window.__TAURI_INTERNALS__={transformCallback:()=>++callbacks,invoke:async(command,args={})=>{
    state.calls.push({command,args:structuredClone(args)});
    if(command==='list_agents')return agents;
    if(command==='cancel_conversation_search')return null;
    if(command==='catalog'){
      const sessions=records[args.agent];
      return {sessions,projects:[...new Set(sessions.map(s=>s.projectDir))].map(project=>({dirName:project,displayPath:`/tmp/${project.slice(1)}`,sessionCount:sessions.filter(s=>s.projectDir===project).length,lastActivity:null})),warnings:[]};
    }
    if(command==='read_session'){
      const meta=records[args.agent].find(s=>s.sessionId===args.sessionId&&s.projectDir===args.projectDir);
      if(!meta)throw Error('Wrong project or agent');
      const events=structuredClone(messages[meta.sessionId]);
      if(state.moveMessage&&meta.sessionId==='aaaa')events.unshift({type:'user',uuid:'inserted',message:{content:'后来插入的消息'}});
      return {meta,events};
    }
    if(command==='search_conversations'){
      const ids=args.query==='目标针'?(args.agent==='codex'?['dddd']:['aaaa','bbbb']):args.query==='旧查询'?['aaaa']:args.query==='新查询'?['bbbb']:[];
      const hits=ids.flatMap(id=>{
        const meta=records[args.agent].find(s=>s.sessionId===id);
        if(!meta||!args.targets.some(t=>t.sessionId===id&&t.projectDir===meta.projectDir))return[];
        return[{sessionId:id,projectDir:meta.projectDir,eventIndex:id==='aaaa'?12:0,eventId:id==='dddd'?null:`hit-${id}`,role:id==='aaaa'?'user':'assistant',snippet:id==='aaaa'?'…用户正文里出现 目标针 😀，标题没有这个词。':id==='bbbb'?`助手正文包含 ${args.query}。`:'另一 Agent 的目标针正文。'}];
      });
      if(state.hold)await new Promise(resolve=>state.pending.push({resolve,preview:()=>args.progress.onmessage(hits.slice(0,1))}));
      if(state.fail)throw Error('Mock search failed');
      return {hits,skipped:args.query==='部分失败'?1:0,cancelled:false};
    }
    throw Error(`Unexpected command: ${command}`);
  }};
}

export const insertedBeforeFirstMatch = [
  { type: 'assistant', uuid: 'inserted', message: { content: 'New conversation entry' } },
  { type: 'assistant', uuid: 'stable', message: { content: 'Keep the open conversation stable' } },
];
