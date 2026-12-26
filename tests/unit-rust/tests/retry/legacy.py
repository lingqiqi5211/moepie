"""Exact Go test literals, pinned to 53919f2f82. Never import or run the server."""
import json
import re

# Lines with multiple table columns use the longest literal (the refusal).
# Keep the line in every row so a difference can be replayed against its source.
SOURCES = {
    'optional': {'optional_fields': '17-22 62-70 157-172 174 176-181 183-198 260 292',
                 'desktop_probe': '23 47 173'},
    'sampling': {'sampling_refused': '19 30 31 33 36 158-160 167 168'},
    'strict': {'strict_refused': '21 22 145-149 156-158'},
    'pass': {'passthrough_refused': '19 90-92 100-102'},
    'message': {'kimi_reasoning_details': '87 90'},
    'token': {'token_field': '17', '../provider/token_field': '18 66 93-97'},
    'floor': {'limit': '16-24 50 125-127'},
    'room': {'reply_room': '122 123 125 127 129'},
    'cap': {'output_cap': '20 129-134', 'reply_room': '130'},
    'channel': {'newapi_no_channel': '19 20 162-164 217'},
    'prefill': {'prefill': '20 21', 'gemini_model_last': '15', 'continuation': '639'},
    'shape': {'commandcode_thinking': '41 114-117 175 182', 'anthropic_shapes': '35 41 194 302',
              'safeguards_refused': '34', 'deferred_tools': '64', 'opencode_deferred': '45'},
    'refs': {'tool_reference_text': '27 164-166 174 175 183'},
    'bound': {'thinking_bound': '21 115-117 125-127 144 199 234'},
    'seal': {'foreign_seal': '21 172-174 190 335'},
    'account': {'effort_accounts': '22 93 101 197-199 207 210'},
    'stream': {'stream_effort_refusal': '156 164 203-208'},
    'effort': {'effort_off_refused': '28 81', 'gateway':'883 904 925 951-954'},
    'required': {'codex_side_effort': '70 152 165-170 177-180', 'wire_effort': '162 200'},
    'thinking': {'gateway': '671 682 696 707 720 739 740 760 761 780 798 799 815 827',
                 'sub2api_think_off': '16 54 64-67', 'wire_effort': '106 108 109 111 113 116',
                 'thinking_off': '158 161 164 167'},
    'enabled': {'desktop_probe': '255 264'},
    'gemini-level': {'aistudio_thinking': '198 268 288 289 291-293 553', 'vertex': '134 135'},
    'tools': {'bedrock': '249', 'tools_effort_none': '49 185'},
    'forced': {'tool_choice_refused': '22 24'},
    'vertex': {'vertex': '136 137'},
    'update': {'effort_update': '149'},
}


def lines(spec):
    for part in spec.split():
        first, last = part.split('-')[0], part.split('-')[-1]
        yield from range(int(first), int(last) + 1)


def literals(line):
    for m in re.finditer(r'`[^`]*`|"(?:[^"\\]|\\.)*"', line):
        s = m.group()
        yield s[1:-1] if s.startswith('`') else json.loads(s)


def read_case(name, n, source):
    line = source[n-1]
    if (name,n) == ('aistudio_thinking',268):
        return '\n'.join(source[n-1:n+8]).split('`')[1]
    parts = list(literals(line))
    msg = max(parts,key=len)
    if (name,n) == ('gateway',740):
        msg = ''.join(parts[1:])
    if (name,n) == ('tools_effort_none',49):
        msg = 'gpt-6'.join(parts)
    if name == 'optional_fields' and n in (20,21,64,65):
        if n in (20,64):
            return json.dumps({'error':{'message':'litellm.BadRequestError: MistralException - '+msg+'\nSee provider docs.', 'type':'invalid_request_error'}})
        return json.dumps({'error':{'message':'Provider returned error','code':400,'metadata':{'provider_name':'synthetic','raw':msg}}})
    if name == 'thinking_off':
        return '{"type":"error","error":{"type":"invalid_request_error","message":'+msg+'}}'
    if name == 'wire_effort' and n < 120:
        return '{"error":{"message":"'+msg+'"}}'
    if name == 'anthropic_shapes':
        msg = msg.replace('thinking.%s','thinking.adaptive').replace('.%s:', '.output_config:')
    return msg.replace('%d','0').removeprefix('data: ')


def requests():
    ref = {'type':'tool_reference','tool_name':'f'}
    return {
        'optional': ('responses',dict.fromkeys('store metadata service_tier thinking enable_thinking prompt_cache_key prompt_cache_options prompt_cache_retention parallel_tool_calls verbosity'.split(), True)),
        'sampling': ('chat',{'temperature':0.2,'top_p':0.4}),
        'strict': ('chat',{'tools':[{'function':{'name':'read','strict':True}}]}),
        'pass': ('responses',{'input':[{'internal_chat_message_metadata_passthrough':{'content_token_count':4,'x':1}}]}),
        'message': ('chat',{'messages':[{'reasoning_details':[{'text':'why'}]}]}),
        'token': ('chat',{'max_tokens':4096}),
        'floor': ('chat',{'max_tokens':1}),
        'room': ('chat',{'max_tokens':393216}),
        'cap': ('chat',{'max_tokens':200000}),
        'channel': ('responses',{}),
        'prefill': ('chat',{'messages':[{'role':'assistant','content':'x'}]}),
        'shape': ('anthropic',{'thinking':{'type':'adaptive','display':'highlights'},'safeguards':{},'messages':[{'role':'system','output_config':{},'content':'s'},{'role':'user','content':'hi'}]}),
        'refs': ('anthropic',{'messages':[{'content':[{'type':'tool_result','content':[ref]}]}]}),
        'bound': ('anthropic',{'messages':[{'content':[{'type':'thinking','signature':'x'},{'type':'text','text':'keep'}]}]}),
        'seal': ('responses',{'input':[{'type':'reasoning','encrypted_content':'x'},{'type':'message'}]}),
        'account': ('responses',{}),'stream': ('chat',{}),
        'effort': ('responses',{'reasoning':{'effort':'minimal'}}),
        'required': ('chat',{}),
        'thinking': ('anthropic',{'thinking':{'type':'disabled'}}),
        'enabled': ('anthropic',{'max_tokens':1,'messages':[{'role':'user','content':'.'}]}),
        'between': ('anthropic',{'thinking':{'type':'disabled'},'output_config':{'effort':'max'}}),
        'gemini-level': ('gemini',{'generationConfig':{'thinkingConfig':{'thinkingLevel':'minimal'}}}),
        'tools': ('chat',{'reasoning_effort':'high','tools':[{'name':'f'}]}),
        'forced': ('anthropic',{}),'vertex': ('gemini',{}),
        'update': ('responses',{'input':[{'type':'configuration_update','reasoning':{'effort':'low'}},{'role':'user'}],'reasoning':{'effort':'high'}}),
        'beta': ('anthropic',{'anthropic_beta':['my-refused-2026-01-01','old']}),
    }


def cases(root):
    for kind, files in SOURCES.items():
        for name,spec in files.items():
            source = (root/(name+'_test.go')).read_text(encoding='utf8').splitlines()
            for n in lines(spec):
                msg = read_case(name,n,source)
                assert msg, (name,n)
                key = 'between' if (name,n)==('thinking_off',158) else kind
                wire,body = requests()[key]
                status = 400
                if key=='channel':
                    status = 404 if 162<=n<=164 else 503
                if name=='optional_fields':
                    match = re.search(r', (400|422|429|500|502|503),',source[n-1])
                    if match: status = int(match[1])
                if name=='gateway' and n in (883,904,952): wire,body='chat',{'reasoning_effort':'none'}
                if key=='token' and n in (93,94): body={'max_completion_tokens':4096}
                if name=='gemini_model_last':wire,body='gemini',{'contents':[{'role':'model','parts':None}]}
                if key=='stream':status={203:401,204:403,205:429,206:503,208:502}.get(n,400)
                if key=='required' and name=='wire_effort':body={'reasoning_effort':'none'}
                if key=='strict' and n in (22,149):wire,body='responses',{'tools':[{'name':'f','strict':True}]}
                yield dict(kind=key,wire=wire,body=body,msg=msg,status=status,source=f'{name}:{n}',sent='xhigh' if name=='effort_accounts' and n==207 else 'high')
    yield from constructed(root)


def constructed(root):
    # Test servers assemble these messages from constants, request fields or format strings.
    def row(key, name, msg, **extra):
        wire,body=requests()[key]
        return dict(kind=key,wire=wire,body=body,msg=msg,status=400,source=name,**extra)
    def parts(name, n):
        return list(literals((root/(name+'_test.go')).read_text(encoding='utf8').splitlines()[n-1]))
    def literal(name, n):
        return max(parts(name,n),key=len)
    for wire in ['chat','responses']:
        detail=[json.loads(literal('optional_fields',n)) for n in [112,115]]
        yield dict(row('optional','optional_fields:112+115',json.dumps({'detail':detail})),
                   wire=wire,status=422,body={'store':False,'metadata':'invalid'})
    yield dict(row('effort','gateway:925',literal('gateway',925)),wire='chat',body={'reasoning_effort':'minimal'})
    yield dict(row('effort','tools_effort_none:45','gpt-6'.join(parts('tools_effort_none',45))),wire='chat',body={'reasoning_effort':'none'})
    yield row('effort','effort_off_refused:78',literal('effort_off_refused',78))
    yield row('enabled','desktop_probe:270',json.dumps({'error':{'message':literal('desktop_probe',255),'type':'upstream_error'}}))
    yield row('room','reply_room:39',literal('reply_room',39)%(1000000,1100000,706784,393216))
    yield dict(row('room','reply_room:159',''.join(parts('reply_room',159))%(970000,64000,1000000)),wire='anthropic',body={'max_tokens':64000})
    yield row('seal','foreign_seal:55',literal('foreign_seal',55))
    for n,source in [(64,21),(71,21),(221,190),(233,190)]:
        a,b=parts('foreign_seal',n)[-2:]
        yield row('seal',f'foreign_seal:{n}',a.removeprefix('data: ')+literal('foreign_seal',source)+b)
    yield row('beta','bedrock:166','`my-refused-2026-01-01`'.join(parts('bedrock',166)[::2]))
    yield row('beta','user_betas:39','{"type":"error","error":{"type":"invalid_request_error","message":"Unexpected value(s) `my-refused-2026-01-01` for the `anthropic-beta` header."}}')
    for value in literals((root/'foreign_seal_test.go').read_text().splitlines()[179]):
        yield row('seal','foreign_seal:180',value)
    for level in ['minimal','medium']:
        case=row('gemini-level','aistudio_thinking:263','[{"error":{"code":400,"message":"Thinking level '+level.upper()+' is not supported for this model. Please retry with other thinking level.","status":"INVALID_ARGUMENT"}}]')
        case['body']['generationConfig']['thinkingConfig']['thinkingLevel']=level
        yield case
    for reason in ['has an invalid type','must not contain streaming index']:
        yield row('message','kimi_reasoning_details:30','{"error":{"message":"the reasoning_details at position 2 entry 0 '+reason+'","type":"invalid_request_error"}}')
    for level,other in [('none',''),('none',"'minimal', "),('minimal',"'none', ")]:
        text=f"Unsupported value: '{level}' is not supported. Supported values are: {other}'low', 'medium', 'high'."
        yield row('stream','stream_effort_refusal:67',json.dumps({'error':{'message':text}}),sent=level)
    for k in ['tool_reference','tool_addition','tool_removal','tool_definition']:
        fragments=parts('deferred_tools',61)
        entry=row('shape','deferred_tools:61',''.join(fragments[:2])+k+''.join(fragments[2:]))
        entry['body']={'messages':[{'role':'user','content':'x'},{'role':'assistant','content':[{'type':'tool_addition'}]}]}
        yield entry
