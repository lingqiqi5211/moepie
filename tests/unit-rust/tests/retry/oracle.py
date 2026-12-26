"""Offline differential fixture. Extract functions from 53919f2f82, never start its gateway."""
import argparse
import json
import os
from pathlib import Path
import random
import re
import subprocess


def functions(root, name, names):
    source = (root / (name + '.go')).read_text(encoding='utf8')
    blocks = []
    for key in names.split():
        start = re.search(r'(?m)^func (?:\([^\n]+?\) )?' + key + r'\(', source)
        assert start, key
        block = source[start.start():].split('\nfunc ')[0]
        blocks.append(block[:block.index('\n}') + 2] if '\n}' in block and not block.splitlines()[0].endswith('}') else block.splitlines()[0])
    return '\n'.join(blocks)


def fragment(root, name, start, end=None):
    s = (root / (name + '.go')).read_text(encoding='utf8')
    i = s.index(start)
    return s[i:s.index(end, i) if end else len(s)]


# The reference snapshot contains internal/ only. Use the standard JSON path,
# eager Go regexps and an in-memory provider with no proactive transformations.
HEADER = r'''package main
import ("bufio";"os";"bytes";"encoding/json";"regexp";"strings";"slices";"strconv";"net/http";"sync";"time";"crypto/sha256";"encoding/hex";"github.com/tidwall/gjson")
type Protocol string
const (Chat Protocol="chat"; Responses Protocol="responses"; Gemini Protocol="gemini"; Anthropic Protocol="anthropic"; tierField="service_tier";cacheKeyField="prompt_cache_key";continueText="Continue.")
type Provider struct {ID string;Account *struct{ User string }}
type Server struct{mu sync.Mutex; unfit,refusedThinking map[string]bool;unfitUntil map[string]time.Time}
var effortRank=[]string{"none","minimal","low","medium","high","xhigh","max","ultra"}
var decodeJSON=json.Unmarshal
var decodeJSONView=json.Unmarshal
var Words=wordsOf
func inputList(b json.RawMessage)(out []json.RawMessage,ok bool){err:=json.Unmarshal(b,&out);return out,err==nil}
var marshalJSON=json.Marshal
var getIn=gjson.GetBytes
func marshalPlain(v any)([]byte,error){var buf bytes.Buffer;e:=json.NewEncoder(&buf);e.SetEscapeHTML(false);err:=e.Encode(v);return bytes.TrimSpace(buf.Bytes()),err}
func adaptiveThinking(b []byte)[]byte{return b}
func deferredOutUpFront(Provider,Protocol,[]byte)bool{return false}
func wordsOf(b []byte)[]byte{return b}
func namedStatusOf([]byte)int{return 0}
func effortUpdated([]byte)string{return ""}
func withEffortUpdated(b []byte,e string)[]byte{panic("no updates in fixture")}
func geminiBodyEffort([]byte)string{return ""}
func offEffort(e string)bool{return e=="none"||e=="minimal"}
type continuation struct{echo,seen string}
'''
MAIN = r'''
func main(){
 scan:=bufio.NewScanner(os.Stdin); enc:=json.NewEncoder(os.Stdout)
 for scan.Scan(){
 var q struct{ Wire Protocol; Kind,Msg,Body string; Status int; Chunks []string }
 if err:=json.Unmarshal(scan.Bytes(),&q);err!=nil{panic(err)}
 b,m,w,h:=[]byte(q.Body),[]byte(q.Msg),q.Wire,q.Status
 p:=Provider{ID:"p"};s:=Server{unfit:map[string]bool{}}
 out:=b; ok:=false
 switch q.Kind {
 case "channel":ok=NoChannel(h,m);out=nil
 case "seal":if h>=400&&foreignReasoning.Match(m){out,ok=withoutReasoning(b);if !ok{out,ok=withoutCompaction(b)}}
 case "tools":if h==400&&toolsWithoutEffort.Match(m)&&bodyEffort(w,b)!="none"{out=withBodyEffort(w,b,"none");ok=true}
 case "gemini-level":if h==400&&geminiRefusedLevel(m)=="minimal"{out=withFields(b,map[string]any{"generationConfig":map[string]any{"thinkingConfig":map[string]any{"thinkingLevel":"low"}}});ok=true}
 case "echo": c:=continuation{echo:q.Msg};out=nil;for _,x:=range q.Chunks{out=append(out,c.unecho(x)...)};ok=true
 case "stream":ok=streamEffortRefused(h,m,"none");out=nil
 case "account":_,ok=effortRefused(m,"high");out=nil
 case "optional","sampling":fs:=append(refusedOptional(h,m,b),refusedSampling(h,m,b)...);ok=len(fs)>0;out=withoutFields(b,fs...)
 case "message":fs:=refusedInMessages(h,m,b);ok=len(fs)>0;out=withoutMessageReasoning(b,fs)
 case "strict":if badRequest(h)&&toolStrictRefusal.Match(m){out,ok=withoutToolStrict(w,b)}
 case "pass":if f,yes:=refusedPassthrough(m);yes&&badRequest(h){out,ok=withoutPassthrough(b,f)}
 case "prefill":if refusesPrefill(h,m){if w==Gemini {out,ok=geminiUserLastBody(b)}else{out,ok=userLastBody(w==Chat,b)}}
 case "token":if badRequest(h){out,ok=WithTokenField(b,TokenFieldWanted(m))}
 case "floor":if h==400{out,ok=withTokenFloor(b,tokenFloor(m))}
 case "room":if n:=replyLeft(m);badRequest(h)&&n>=leastReplyLeft{out,ok=withReplyCap(w,b,n)}
 case "cap":if outputFieldRefused(h,m){out=withMaxOutput(w,b,statedOutputCap(m,bodyOutput(w,b)));ok=!bytes.Equal(b,out)}
 case "shape","refs","bound":if badRequest(h){ok=s.refuseShapes(p,m,b)||s.refuseBoundThinking(p,m,b);out=s.withoutRefusedThinking(p,s.withoutRefusedShapes(p,b))}
 case "beta":if badRequest(h){ok=len(s.refuseBetas(p,m))>0;out=s.bodyBetas(p,b)}
 case "effort":if h==400 && offEffort(bodyEffort(w,b)) && effortLevelsNamed.Match(m){out=withBodyEffort(w,b,"low");ok=true}
 default:panic(q.Kind)
 }
 if !ok{out=nil}
 enc.Encode(map[string]any{"wire":w,"kind":q.Kind,"status":h,"msg":q.Msg,"body":q.Body,"retry":ok,"out":string(out),"chunks":q.Chunks})
 };if err:=scan.Err();err!=nil{panic(err)}
}
'''


def build(old, dest):
    root = old / 'internal/gateway'
    g = lambda a, b: fragment(root, 'gateway', a, b)
    chunks = [HEADER, functions(root,'gateway','fits markUnfit withFields withoutFields withBodyEffort bodyEffort'),
              g('var optionalFields =', 'func samplingFieldRefused'),
              g('func refusedFields(', 'func (s *Server) withoutRefused('),
              g('func refusedInMessages(', 'func wrongEndpoint('),
              g('var effortLevelsNamed =', 'func bodyEffort('),
              fragment(root,'effort_accounts','var (\n','func modelTakes('),
              fragment(root,'chattidy','var messageReasoning =','func reasoningText('),
              functions(root,'chattidy','reasoningText asReasoningContent reasoningDetailsAsContent withoutMessageReasoning editMessages withoutMessageFields'),
              fragment(root,'prefill','var prefillRefusal =','func prefillRefused('),
              functions(root,'prefill','refusesPrefill userLastBody geminiUserLastBody'),
              fragment(root,'strict_refused','var toolStrictRefusal ='),
              fragment(root,'passthrough_refused','const passthroughKey =','func (s *Server) withoutRefusedPassthrough'),
              fragment(root,'anthropic_shapes','const (','func withoutForeignDisplay('),
              fragment(root,'anthropic_shapes','func withDisplay(', 'func deferredOutUpFront('),
              fragment(root,'thinking_bound','var boundRefusal ='),
              fragment(root,'limit','var tooFewTokens ='),
              fragment(root,'maxoutput','func withMaxOutput(', 'func namesOutput('),
              functions(root,'maxoutput','outputFieldRefused bodyOutput'),
              fragment(root,'maxoutput','var outputCapWords =','type outputCaps struct'),
              fragment(root,'../provider/token_field','const ('),
              fragment(root,'betas','var unexpectedBetas ='),
              functions(root,'betas','betaKey bodyBetas betas'),
              fragment(root,'betas','var bedrockBetas =','func askedBetas('),
              'func (Provider) IsBedrock() bool{return false}\nfunc (Provider) IsVertex()bool{return false}',
              functions(root,'../catalog/catalog','NoChannel'),
              fragment(root,'affinity','var foreignReasoning =','\n'),
              fragment(root,'affinity','type sealedItem struct','// seals are the sealed'),
              functions(root,'affinity','withoutReasoning withoutCompaction withoutKinds'),
              fragment(root,'chat','var geminiLevelRefused =','// refusesThinkingConfig'),
              g('var toolsWithoutEffort =','// effortRequired'),
              functions(root,'continuation','unecho'), MAIN]
    s='\n'.join(chunks).replace('provider.','').replace('lazyre.New','regexp.MustCompile').replace('lazyre.RE','regexp.Regexp')
    dest.mkdir(exist_ok=True, parents=True)
    (dest/'main.go').write_text(s,encoding='utf8')
    (dest/'go.mod').write_text('module oracle\n\ngo 1.25\n\nrequire github.com/tidwall/gjson v1.19.0\n',encoding='utf8')
    subprocess.run(['go','build','-mod=mod','-o','oracle','.'],cwd=dest,check=True,env=dict(os.environ,GOPROXY='off',GOSUMDB='off',GOTOOLCHAIN='local'))


def fixtures(seed):
    rng=random.Random(seed)
    chat,res,anth,gem='chat','responses','anthropic','gemini'
    for i in range(64):
        yes=i%4<2
        bad=i%4==3
        status=500 if bad else rng.choice([400,422])
        tag=rng.randrange(1,1000000)
        def row(kind,wire,body,msg,status=status,**kw):
            body['z']=tag
            return json.dumps(dict(kind=kind,wire=wire,body=json.dumps(body,separators=(',',':'),sort_keys=True),msg=msg,status=status,**kw))+'\n'
        for wire in (chat,res,anth,gem):
            k={chat:rng.choice(['max_tokens','max_completion_tokens']),res:'max_output_tokens',anth:'max_tokens',gem:'maxOutputTokens'}[wire]
            def tokens(n):
                if wire==gem:return {'generationConfig':{k:n,'other':tag}}
                if wire==anth:return {k:n,'thinking':{'type':'enabled','budget_tokens':n-1}}
                return {k:n}
            n=rng.randrange(512,20000)
            yield row('cap',wire,tokens(n+1 if yes or bad else n),f'{k} limit {n}')
            yield row('floor',wire,tokens(1 if yes else 64),'max_tokens must be greater than '+str(rng.randrange(2,60)),500 if bad else 400)
            left=rng.randrange(8192,18000) if yes else rng.randrange(1,8192)
            msg=rng.choice([f'maximum context length is {left+tag} tokens ({tag} in the messages, 20000 in the completion)',f'input length and `max_tokens` exceed context limit: {tag} + 20000 > {tag+left}',f'maximum context length is {left+tag} tokens and your prompt contains at least {tag} input tokens'])
            yield row('room',wire,tokens(20000),msg)
            k=rng.choice(['top_p','temperature'])
            yield row('sampling',wire,{k:0.2},f"Unsupported parameter: '{k}'" if yes or bad else f"Unsupported value: '{k}'")
            if wire!=anth:
                k=rng.choice('store metadata service_tier prompt_cache_key prompt_cache_retention prompt_cache_options safety_identifier stream_options parallel_tool_calls verbosity thinking enable_thinking'.split())
                msg=rng.choice([f"Unknown name '{k}'",f"The property '{k}' is not supported",f'Unsupported parameter: {k}',json.dumps({'detail':[{'loc':['body',k],'type':'extra_forbidden'}]})]) if yes or bad else rng.choice([f"Unknown name '{k}' at 'other'",f"Invalid value: '{k}'",json.dumps({'param':'model','message':f"Unknown field '{k}'"})])
                yield row('optional',wire,{k:True,'nested':{k:True}},msg)
                body={'contents':[{'role':'model' if yes else 'user','parts':[{'text':'x'}]}]} if wire==gem else {'messages' if wire==chat else 'input':[{'role':'assistant' if yes else 'user','content':'x'}]}
                yield row('prefill',wire,body,'Requests ending with a model turn are not supported' if wire==gem else 'does not support assistant message prefill')
            if wire in [chat,res]:
                tool={'strict':bool(tag%2),'name':'f'}
                yield row('strict',wire,{'tools':[{'function':tool} if wire==chat else tool]},('Unsupported parameter: ' if yes or bad else 'Invalid type for ')+('tools[0].function.strict' if wire==chat else 'tools[0].strict'))
                e=rng.choice(['none','minimal']) if yes else 'high'
                yield row('effort',wire,{'reasoning_effort':e} if wire==chat else {'reasoning':{'effort':e}},f"Unsupported value: '{e}' is not supported. Use low, medium, high.",500 if bad else 400)
                yield row('account',wire,{},"Unsupported value: 'high' is not supported" if yes else 'Invalid input',400)
                yield row('stream',wire,{},"Unsupported value: 'none' is not supported, use low, high" if yes or bad else 'Unsupported shipping priority low, medium',500 if bad else rng.choice([400,502]))
        k='internal_chat_message_metadata_passthrough'
        yield row('pass',res,{'input':[{k:{'x':tag,'y':7}}]},f"Unknown parameter: 'input[0].{k}"+ (rng.choice(['.x','']) if yes else '.absent')+"'")
        k=rng.choice(['reasoning','reasoning_details','reasoning_content'])
        yield row('message',chat,{'messages':[{k:[{'text':'x'}] if k=='reasoning_details' else 'x'}]},f'the {k} at position {tag}' if yes or bad else 'invalid input')
        yield row('token',chat,{'max_tokens':tag},'use max_completion_tokens' if yes or bad else 'use max_tokens')
        yield row('shape',anth,{'thinking':{'type':'adaptive','display':'highlights'}},rng.choice(['Invalid input at thinking','thinking.adaptive.display: Extra inputs are not permitted','thinking.adaptive.display: Input should be omitted']) if yes or bad else 'Invalid input at thinking.display')
        yield row('refs',anth,{'messages':[{'content':[{'type':'tool_result','content':[{'type':'tool_reference','tool_name':'f'}]}]}]},rng.choice(["got 'tool_reference'",'missing field `content`']) if yes or bad else 'expected `tool_reference`')
        yield row('bound',anth,{'messages':[{'content':[{'type':'thinking','signature':str(tag+j)} for j in range(4)]}]},f'messages.0.content.{tag%4}: Invalid signature in thinking block' if yes or bad else 'invalid input')
        yield row('beta',anth,{'anthropic_beta':['new','old']},'Unexpected value `new` for the `anthropic-beta`' if yes or bad else 'invalid beta')
        yield row('tools',chat,{'reasoning_effort':rng.choice(['high','xhigh']),'tools':[{'name':'f'}]},"Function tools with reasoning_effort are not supported here, set reasoning_effort to 'none'." if yes or bad else 'Invalid reasoning',500 if bad else 400)
        yield row('gemini-level',gem,{'generationConfig':{'thinkingConfig':{'thinkingLevel':'minimal'}}},rng.choice(['thinking_level MINIMAL is not supported','Thinking level is unsupported: THINKING_LEVEL_MINIMAL']) if yes or bad else 'unknown input',500 if bad else 400)
        yield row('seal',res,{'input':[{'type':rng.choice(['reasoning','compaction','compaction_summary']),'encrypted_content':str(tag)},{'type':'message','content':str(tag)}]},rng.choice(['invalid_encrypted_content','could not verify encrypted content','encrypted content could not be decrypted']) if yes else 'invalid content')
        for wire in [chat,res,anth,gem]:
            yield row('channel',wire,{},rng.choice(['no available channel','没有可用渠道','无可用渠道']) if yes or bad else 'unknown model',500 if bad else rng.choice([404,503]))
        for wire in [chat,anth]:
            prefix=str(tag);j=rng.randrange(len(prefix));yield row('echo',wire,{},prefix,200,chunks=[prefix[:j],prefix[j:]+'tail' if yes else 'different'])


if __name__=='__main__':
    p=argparse.ArgumentParser()
    p.add_argument('old',type=Path)
    p.add_argument('scratch',type=Path)
    p.add_argument('--seed',type=int,default=53919)
    args=p.parse_args()
    build(args.old,args.scratch)
    subprocess.run([args.scratch/'oracle'],input=''.join(fixtures(args.seed)),text=True,check=True)
