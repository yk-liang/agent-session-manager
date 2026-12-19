import test from 'node:test';
import assert from 'node:assert/strict';
import { canRenderMarkdown, externalMarkdownLink, highlightMarkdown } from '../../src/markdown.ts';

test('real Markdown is recognized while plain text, raw JSON and tags retain their original form',()=>{
  for(const text of ['# 标题','标题\n===','**加粗**','*斜体*','`code`','- 第一项\n- 第二项','1. 第一项\n2. 第二项','> 引用','```js\nlet a=1\n```','| a | b |\n|---|---|\n|1|2|','~~删除~~','[1](https://example.com)']) assert.equal(canRenderMarkdown(text),true,text);
  for(const text of ['纯文本\n保留换行','第一段\n\n第二段','mode_id_abc_def','<environment_context>test</environment_context>','{"value":"**literal**"}','["**literal**"]','2026-10-19 [INFO] no format','https://example.com/path','联系 user@example.com','[ref]: https://example.com']) assert.equal(canRenderMarkdown(text),false,text);
});

test('only an active match in hidden markup or an address forces plain text',()=>{
  const text='[目标](https://目标) **目标**';
  const node=(value,start,end)=>({type:'text',value,position:{start:{offset:start},end:{offset:end}}});
  const render=active=>{
    const tree={type:'root',children:[
      {type:'element',tagName:'a',properties:{href:'https://目标'},children:[node('目标',1,3)]},
      {type:'element',tagName:'strong',children:[node('目标',19,21)]},
    ]};
    const highlights=[1,13,19].map(start=>({start,end:start+2,active:start===active}));
    highlightMarkdown({text,highlights})(tree);
    return tree.children;
  };
  const [body]=render(19);
  assert.equal(body.children[0].properties.href,'https://目标');
  assert.equal(body.children[0].children[0].tagName,'mark');
  assert.equal(body.children[0].children[0].properties.ariaCurrent,undefined);
  assert.equal(body.children[1].children[0].properties.ariaCurrent,'true');
  const plain=render(13);
  assert.equal(plain.map(n=>n.value??n.children[0].value).join(''),text);
  assert.equal(plain[3].properties.ariaCurrent,'true');
});

test('code highlights skip the fence language and retain Unicode source positions',()=>{
  const text='```go\n😀go\n```';
  const tree={type:'root',children:[{type:'element',tagName:'code',position:{start:{offset:0},end:{offset:text.length}},
    children:[{type:'text',value:'😀go\n'}]}]};
  highlightMarkdown({text,highlights:[{start:3,end:5},{start:8,end:10,active:true}]})(tree);
  const code=tree.children[0].children[0];
  assert.equal(code.children[0].value,'😀');
  assert.equal(code.children[1].children[0].value,'go');
  assert.equal(code.children[1].properties.ariaCurrent,'true');
});

test('external links only open safe schemes',()=>{
  assert.equal(externalMarkdownLink('javascript:alert(1)'),false);
  assert.equal(externalMarkdownLink('file:///etc/passwd'),false);
  assert.equal(externalMarkdownLink('https://example.com'),true);
});

test('a literal backtick in inline code maps to its content rather than the delimiter',()=>{
  const text='`` ` ``';
  const render=start=>{
    const tree={type:'root',children:[{type:'element',tagName:'code',position:{start:{offset:0},end:{offset:text.length}},
      children:[{type:'text',value:'`'}]}]};
    highlightMarkdown({text,highlights:[{start,end:start+1,active:true}]})(tree);
    return tree.children[0];
  };
  assert.equal(render(0).tagName,'mark');
  assert.equal(render(3).children[0].children[0].tagName,'mark');
});
