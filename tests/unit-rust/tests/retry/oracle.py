"""Offline differential fixture. Extract functions from 53919f2f82, never start its gateway."""
import argparse
import json
import os
from pathlib import Path
import random
import re
import subprocess

from legacy import cases, requests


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
var EffortRank=[]string{"none","minimal","low","medium","high","xhigh","max","ultra"}
var effortRank=EffortRank
var decodeJSON=json.Unmarshal
var decodeJSONView=json.Unmarshal
var EffortAliases=map[string]string{}
func inputList(b json.RawMessage)(out []json.RawMessage,ok bool){err:=json.Unmarshal(b,&out);return out,err==nil}
var marshalJSON=json.Marshal
var getIn=gjson.GetBytes
func marshalPlain(v any)([]byte,error){var buf bytes.Buffer;e:=json.NewEncoder(&buf);e.SetEscapeHTML(false);err:=e.Encode(v);return bytes.TrimSpace(buf.Bytes()),err}
func adaptiveThinking(b []byte)[]byte{return b}
func deferredOutUpFront(Provider,Protocol,[]byte)bool{return false}
func wordsOf(b []byte)[]byte{return Words(b)}
func namedStatusOf([]byte)int{return 0}
func effortUpdated([]byte)string{return ""}
func withEffortUpdated(b []byte,e string)[]byte{panic("no updates in fixture")}
func geminiBodyEffort([]byte)string{return ""}
func offEffort(e string)bool{return e=="none"||e=="minimal"}
type continuation struct{echo,seen string}
'''
MAIN = r'''
func main(){
 scan:=bufio.NewScanner(os.Stdin);scan.Buffer(nil,512*1024); enc:=json.NewEncoder(os.Stdout)
 for scan.Scan(){
 var q struct{ Wire Protocol; Kind,Msg,Body,Format,Source,Sent,Plain string; Status int; Chunks []string; Contract json.RawMessage }
 if err:=json.Unmarshal(scan.Bytes(),&q);err!=nil{panic(err)}
 b,m,w,h:=[]byte(q.Body),[]byte(q.Msg),q.Wire,q.Status
 p:=Provider{ID:"p"};s:=Server{unfit:map[string]bool{}}
 out:=b; ok:=false;mark:=""
 switch q.Kind {
 case "merged":out=merged(b,q.Msg);ok=true
 case "filled":out,ok=WithTokenField(b,TokenFieldWanted(m));if ok{out=withoutFields(out,"max_completion_tokens")}
 case "trial":ok=effortLevelsNamed.Match(m);out=nil
 case "channel":ok=NoChannel(h,m);out=nil
 case "seal":if h>=400&&foreignReasoning.Match(m){out,ok=withoutReasoning(b);if !ok{out,ok=withoutCompaction(b)}}
 case "tools":if h==400&&toolsWithoutEffort.Match(m)&&bodyEffort(w,b)!="none"{out=withBodyEffort(w,b,"none");ok=true}
 case "gemini-level":
    level:=strings.ToLower(gjson.GetBytes(b,"generationConfig.thinkingConfig.thinkingLevel").String())
    if h==400 && (geminiRefusedLevel(m)==level || offEffort(level)&&effortLevelsNamed.Match(m)) {
        left:=slices.DeleteFunc([]string{"minimal","low","medium","high"},func(l string)bool{return l==level})
        out=withFields(b,map[string]any{"generationConfig":map[string]any{"thinkingConfig":map[string]any{"thinkingLevel":NearestEffort(level,left)}}});ok=true
    }
 case "echo": c:=continuation{echo:q.Msg};out=nil;for _,x:=range q.Chunks{out=append(out,c.unecho(x)...)};ok=true
 case "stream":ok=streamEffortRefused(h,m,q.Sent);out=nil
 case "account":takes,yes:=effortRefused(m,q.Sent);ok=yes;mark=strings.Join(takes,",");out=nil
 case "forced":ok=h==400&&toolChoiceRefused.Match(m);out=nil
 case "vertex":ok=h==400&&vertexSignatureRefused.Match(m);out=nil
 case "update":if h==400&&bytes.Contains(m,[]byte("configuration_update")){out=[]byte(q.Plain);ok=true}
 case "enabled","thinking","between":if h==400 {
    if asksBetweenTools.Match(m){out,ok=withBetweenTools(b)}else if refusesThinkingOff(m){out,ok=withoutThinkingOff(b)}else if thinkingNeededRefusal.Match(m){out,ok=withThinkingEnabled(b)}
 }
 case "required":if h==400 {
    if w==Chat && mandatoryReasoning.Match(m){out,ok=withoutReasoningOff(b)}
    if !ok && needsReasoning(bodyEffort(w,b),m){out=withBodyEffort(w,b,"low");ok=true}
 }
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
 case "effort":if e:=bodyEffort(w,b);h==400 && offEffort(e) && effortLevelsNamed.Match(m){out=withBodyEffort(w,b,"low");ok=true;mark="off";if otherOffNamed[e].Match(m){mark=e}}
 default:panic(q.Kind)
 }
 if !ok{out=nil}
 enc.Encode(map[string]any{"wire":w,"kind":q.Kind,"status":h,"msg":q.Msg,"body":q.Body,"retry":ok,"out":string(out),"chunks":q.Chunks,"format":q.Format,"source":q.Source,"sent":q.Sent,"mark":mark,"plain":q.Plain,"contract":q.Contract})
 };if err:=scan.Err();err!=nil{panic(err)}
}
'''


def build(old, dest):
    root = old / 'internal/gateway'
    g = lambda a, b: fragment(root, 'gateway', a, b)
    # Use the exact same-role merge and missing-tool pairing from anthropicBody.
    merge = fragment(root, 'anthropic', 'var msgs []aMessage\n\tpush :=', '\n\tfor _, m := range r.Messages')
    chunks = [HEADER,
              fragment(root,'anthropic','type aBlock struct', '// ephemeral marks'),
              fragment(root,'anthropic','type aMessage struct','// buildAnthropic renders'),
              functions(root,'anthropic','pairToolBlocks blocksCallsLast resultSaid'),
              '''func merged(body []byte,text string) []byte {
              var req struct{Messages []struct{Role string; Content json.RawMessage}}; if err:=json.Unmarshal(body,&req);err!=nil{panic(err)}
              ''' + merge + '''
              for _,m:=range req.Messages{var blocks []aBlock;var t string
              if json.Unmarshal(m.Content,&t)==nil {if strings.TrimSpace(t)!=""{blocks=[]aBlock{{Type:"text",Text:t}}}} else if err:=json.Unmarshal(m.Content,&blocks);err!=nil{panic(err)}
              push(m.Role,blocks)}
              push("assistant",[]aBlock{{Type:"text",Text:strings.TrimRight(text," ")}})
              raw,_:=json.Marshal(pairToolBlocks(msgs));var turns any;json.Unmarshal(raw,&turns)
              out,_:=json.Marshal(map[string]any{"messages":turns});return out}''',
              functions(root,'gateway','fits markUnfit withFields withoutFields withBodyEffort bodyEffort withoutReasoningOff'),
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
              functions(root,'../catalog/catalog','NoChannel Words NearestEffort EffortLevel'),
              fragment(root,'thinking_needed','var thinkingNeededRefusal =','\n'),
              'const neededBudget=1024',functions(root,'thinking_needed','withThinkingEnabled'),
              functions(root,'anthropic','withBetweenTools withoutThinkingOff refusesThinkingOff'),
              functions(root,'decide','outputConfigEffort'),functions(root,'ir','effortOf'),
              *[fragment(root,'anthropic','var '+n+' =','\n') for n in ('asksBetweenTools','alwaysThinks','thinkingOffRefused')],
              g('var effortRequired =','// OpenRouter rejects'),
              g('var mandatoryReasoning =','\n'),g('var toolChoiceRefused =','\n'),
              fragment(root,'vertex','var vertexSignatureRefused =','\n'),
              fragment(root,'affinity','var foreignReasoning =','\n'),
              fragment(root,'affinity','type sealedItem struct','// seals are the sealed'),
              functions(root,'affinity','withoutReasoning withoutCompaction withoutKinds'),
              fragment(root,'chat','var geminiLevelRefused =','// refusesThinkingConfig'),
              g('var toolsWithoutEffort =','// effortRequired'),
              functions(root,'continuation','unecho'), MAIN]
    s='\n'.join(chunks).replace('provider.','').replace('catalog.EffortAliases','EffortAliases').replace('lazyre.New','regexp.MustCompile').replace('lazyre.RE','regexp.Regexp')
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


def variants(kind, msg, status):
    yield 'plain', msg
    yield 'openai', json.dumps({'error':{'message':msg,'type':'invalid_request_error','param':None,'code':None}})
    yield 'anthropic', json.dumps({'type':'error','error':{'type':'invalid_request_error','message':msg}})
    yield 'gemini', json.dumps({'error':{'code':status,'message':msg,'status':'INVALID_ARGUMENT'}})
    yield 'relay', json.dumps({'error':{'type':'new_api_error','message':'Provider returned error','metadata':{'raw':json.dumps({'error':{'message':msg}})}}})
    yield 'unicode', json.dumps({'error':{'message':'上游拒绝：'+msg}}, ensure_ascii=True)
    yield 'apostrophe', "The model's endpoint doesn't accept this request. "+msg
    yield 'chinese', {'channel':'该分组暂无可用渠道','thinking':'该模型始终支持思考，不可关闭'}.get(kind,'请求参数值不合法，请检查后重试')


def extra():
    for key,positive in {
        'enabled':'thinking.type must be "enabled"',
        'thinking':r'gpt-6.1-sol does not support reasoning effort "none"; use low, medium, high, xhigh or max',
        'between':'To turn thinking off on this model, send "thinking": {"type": "between_tools"} instead of {"type": "disabled"}',
        'required':'Reasoning effort is required for this model',
        'forced':'tool_choice: type "tool" and "any" are not supported for this model.',
        'vertex':'Invalid thought signature.',
        'update':"Invalid value: 'configuration_update'.",
    }.items():
        wire,body=requests()[key]
        for i in range(64):
            yield dict(kind=key,wire=wire,body={**body,'z':i},msg=positive if i%2==0 else 'The reasoning is missing in messages[0]',status=400 if i%4!=3 else 503)
    for key,wire,body,m in [
        ('effort','responses',{'reasoning':{'effort':'minimal'}},"'minimal' is not supported with the 'gpt-5.1' model. Supported values are: 'none', 'low', 'medium', and 'high'."),
        ('effort','chat',{'reasoning_effort':'none'},"'none' is not supported. Supported values are: 'minimal', 'low', 'medium', and 'high'."),
        ('token','chat',{'max_tokens':16384},"Error 1210: 'max_tokens' is not supported. Use 'max_completion_tokens' instead."),
        ('seal','responses',requests()['seal'][1],'Could not decrypt the provided encrypted_content'),
        ('refs','anthropic',requests()['refs'][1],"This endpoint doesn't support tool_reference"),
        ('refs','anthropic',requests()['refs'][1],'tool_reference forgot required field'),
        ('thinking','anthropic',requests()['thinking'][1],'thinking cannot be turned off'),
        ('required','chat',{'reasoning_effort':'minimal'},'Reasoning is mandatory for this endpoint and cannot be disabled.'),
        ('account','responses',{},'Unsupported value: \'high\' is not supported. Supported values are: "none", "low".'),
    ]:
        yield dict(kind=key,wire=wire,body=body,msg=m,status=400)


def targeted_cases():
    def row(kind, wire, body, error, fmt):
        return dict(kind=kind, wire=wire, body=body, msg=json.dumps(error), status=400, format=fmt)

    for wire, field in [('chat','max_tokens'), ('responses','max_output_tokens'),
                        ('anthropic','max_tokens'), ('gemini','maxOutputTokens')]:
        body = {field:200000}
        if wire == 'gemini':
            body = {'generationConfig':body}
        for suffix in [' exceeds the model limit (8192)', ' (200000) exceeds the maximum (8192)',
                       ' (8192)', ': 200000 (8192)', ' must be less than 8192 (2013)', ' error (1210)']:
            yield row('cap', wire, body, {'error':{'message':field+suffix}}, 'parentheses')

    for wire, body in [('chat',{'reasoning_effort':'none'}), ('responses',{'reasoning':{'effort':'none'}})]:
        for param in ['reasoning', 'reasoning.effort', 'messages[1].reasoning_content', 'reasoning.summary']:
            error = {'param':param, 'message':'Reasoning is mandatory for this endpoint and cannot be disabled.'}
            yield row('required', wire, body, {'error':error}, 'param')
            error['message'] = "Unsupported value: 'none' is not supported. Use low, medium or high."
            yield row('stream', wire, body, {'error':error}, 'param')
            yield row('stream', wire, body, {'response':{'error':error}}, 'param')


def envelope_cases():
    def row(kind, wire, body, msg):
        return dict(kind=kind, wire=wire, body=body, msg=msg, status=400, format='envelope')

    for field, wire in [('max_tokens','chat'), ('max_output_tokens','responses')]:
        for msg in [
            json.dumps({'error':{'message':field+' limit 8192 (details: {"code":400})'}}),
            field+' must be <= 8192; payload=[{"role":"user","content":"hi"}]',
            'context={"model":"test"} error='+json.dumps({'error':{'message':field+' limit 8192'}}),
            json.dumps({'error':{'param':field, 'message':'Must be at most 8192'}}),
            json.dumps({'detail':[{'type':'less_than','loc':['body',field],'msg':'must be less than 8192'}]}),
            *[json.dumps({'code':400,key:field+' limit 8192'}) for key in ['err','error_msg','reason','novel']],
        ]:
            yield row('cap',wire,{field:16384},msg)
    for param in ['text.verbosity','reasoning.effort']:
        for kind in ['account','stream','effort']:
            e = 'high' if kind=='account' else 'none'
            error = {'error':{'param':param,'message':f"Unsupported value: '{e}' is not supported. Use low, medium, high."}}
            for value in [{'response':error},{'error':{'metadata':{'raw':json.dumps(error)}}}]:
                yield row(kind,'responses',{'reasoning':{'effort':e}},json.dumps(value))
    msg=json.dumps({'error':{'param':'enable_thinking','message':'The value of the enable_thinking parameter is restricted to True.'}})
    yield row('thinking','anthropic',requests()['thinking'][1],msg)
    yield row('required','chat',{'reasoning_effort':'none'},msg)
    yield row('thinking','anthropic',requests()['thinking'][1],r'ctx={"model":"test"} body={"error":{"message":"\u601d\u8003\u4e0d\u53ef\u5173\u95ed"}}')
    yield row('thinking','anthropic',requests()['thinking'][1],json.dumps({'error':{'message':r'upstream does not support reasoning effort \"none\"; use low, medium, high'}}))
    yield row('refs','anthropic',requests()['refs'][1],"Unexpected 'tool_reference' block")
    yield row('forced','anthropic',{},r'{"error":{"message":"tool_choice: type \u0022tool\u0022 and \u0022any\u0022 are not supported for this model."}}')


def review_cases(seed):
    rng = random.Random(seed)
    def row(kind, body, msg, wire='chat', **kw):
        return dict(kind=kind, body=body, msg=msg, wire=wire, status=400, format='review', **kw)

    # Record independent outcomes before invoking either implementation.
    # A zero cap means no retry. No expected output is taken from Rust.
    def cap(msg, old, new):
        def result(n):
            return [bool(n), '{"max_tokens":%d}' % n if n else '', '']
        return row('cap', ask, msg, contract=[result(old),result(new)])

    ask = {'max_tokens':16384}
    for _ in range(8):
        limit = rng.randrange(4096, 8193)
        text = f'max_tokens limit {limit}'
        wrapper = f'wrap{rng.randrange(10000)}'
        for run in ['[0]', '{']:
            yield cap(run*257 + text, limit, limit)
        for obj in [{'input':16384,'info':text}, {'error':True,'info':text},
                    {'content':'echo','info':text}, {wrapper:[{'reason':text}]}]:
            yield cap(json.dumps(obj), limit, limit)
        for key in ['messages','input']:
            yield cap(json.dumps({wrapper:[{key:[{'content':text}]}]}), limit, 0)
        for path in [{'param':'max_tokens'}, {'loc':['body','max_tokens']}]:
            msg = 'exceeds the configured limit for this model ' * 4 + f'requested 16384, request_id 1234, error code 1210, at most {limit}'
            yield cap(json.dumps({'error':dict(path,message=msg)}), 0, limit)
    for outer in [{'param':'store','code':'unsupported_parameter'},
                  {'loc':['body','store'],'type':'extra_forbidden'}]:
        for child in [{'detail':'not accepted'}, {'param':'metadata','detail':'not accepted'}]:
            yield row('optional', {'store':True,'metadata':{}}, json.dumps(dict(outer,message=json.dumps(child))))
    for level in ['none','minimal']:
        yield row('effort', {'reasoning_effort':level}, rf"model does not support reasoning effort \'{level}\'; use low, medium, high")
    yield row('optional', '{"custom":1e400,"store":true}', "Unknown field 'store'")
    yield cap(r'relay {\"input\":\"max_tokens limit 8192\",\"info\":\"bad value\"}', 8192, 0)
    for n in [1024,1025,8192,16000,18000]:
        body = {'max_tokens':32000,'thinking':{'type':'enabled','budget_tokens':16000}}
        yield row('cap', body, f'max_tokens limit {n}', 'anthropic', sent='adaptive')
    yield row('forced', {}, 'tool_choice: type "tool" and "any" are not supported for this model.', 'anthropic')
    yield row('vertex', {}, 'Invalid thought signature', 'gemini')
    yield row('filled', dict(ask,tool_choice='auto'), 'Use max_completion_tokens')
    yield row('update', {'input':[{'type':'configuration_update','reasoning':{'effort':'low'}},{'role':'user','content':'hi'}], 'reasoning':{'effort':'high'},'tool_choice':'auto'}, 'Invalid configuration_update', 'responses')
    for wire in ['chat','anthropic']:
        yield row('echo', {}, 'Hello world', wire, chunks=['Hello'])
    turn={'role':'user','parts':[{'text':'maxOutputTokens limit 8192'}]}
    for echo in [{'debug':{'contents':[turn]}},{'turn':turn}]:
        yield row('cap', {'generationConfig':{'maxOutputTokens':16384}},json.dumps({'error':dict(echo,message='bad')}),'gemini',
                  contract=[[True,'{"generationConfig":{"maxOutputTokens":8192}}',''],[False,'','']])
    for key in ['temperature','store']:
        msg=json.dumps({'error':{'code':'invalid_value','param':key,'details':[{'code':'unsupported_parameter','param':'store','message':"Unsupported parameter: 'store'"}]}})
        # Go checks the outer param against the body. The child reports a
        # store rejection only when the invalid value describes another key.
        kept=[False,'','']
        dropped=[True,'{"temperature":2.0}','']
        yield row('optional',{'temperature':2.0,'store':True},msg,
                  contract=[kept,dropped] if key=='temperature' else [dropped,kept])
    for chunk in [r'\"a\",'*10000,'"a",'*16000]:
        yield cap(('['*256+chunk).ljust(65536),0,0)
    for blocks in ['', '   ', [{'type':'text','text':'old'}], [{'type':'thinking','thinking':'a','signature':'sig'},
                    {'type':'tool_use','id':'id','name':'f','input':{'n':1}}]]:
        yield row('merged', {'messages':[{'role':'assistant','content':blocks}]}, 'next  ', 'anthropic')
    # The Go column tests the non-Vertex Chat restoration predicate at
    # gateway.go:7402. Other legacy branches can make a new send first.
    for msg, old, new in [('thinking.type must be enabled',False,True),
                          ('thinking level none is not supported',False,True),
                          ('priority must be low, medium, or high',True,False),
                          (json.dumps({'error':{'param':'reasoning_effort','message':"Input should be 'low', 'medium' or 'high'"}}),True,True),
                          ('reasoning_effort must be one of: low, medium, high',True,True),
                          (json.dumps({'error':{'param':'priority','message':"Input should be 'low', 'medium' or 'high'"}}),True,False),
                          ('Invalid reasoning effort, use low, medium, high',True,True)]:
        yield row('trial', {'reasoning_effort':'high','tools':[{}]}, msg,
                  contract=[[old,'',''],[new,'','']])


def expanded(seed, old):
    from itertools import chain
    for q in chain(map(json.loads,fixtures(seed)),extra(),cases(old/'internal/gateway'),targeted_cases(),envelope_cases(),review_cases(seed)):
        kind=q['kind']
        if not isinstance(q['body'],str): q['body']=json.dumps(q['body'],sort_keys=True,separators=(',',':'))
        if kind=='update':
            plain=json.loads(q['body']);plain['input'].pop(0);plain['reasoning']['effort']='low'
            q['plain']=json.dumps(plain,sort_keys=True,separators=(',',':'))
        if kind=='stream' and q.get('sent')!='minimal': q['sent']='none'
        q.setdefault('sent','high')
        if 'format' in q:
            formats=[(q['format'], q['msg'])]
        elif 'source' in q or kind=='echo':
            formats=[('legacy' if 'source' in q else 'chunks', q['msg'])]
        else:
            formats=variants(kind,q['msg'],q['status'])
        for fmt,msg in formats:
            assert len(msg)>0
            yield json.dumps(dict(q,format=fmt,msg=msg))+'\n'


if __name__=='__main__':
    p=argparse.ArgumentParser()
    p.add_argument('old',type=Path)
    p.add_argument('scratch',type=Path)
    p.add_argument('--seed',type=int,default=53919)
    args=p.parse_args()
    build(args.old,args.scratch)
    subprocess.run([args.scratch/'oracle'],input=''.join(expanded(args.seed,args.old)),text=True,check=True)
