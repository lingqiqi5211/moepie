import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Sandbox } from "./hosts.ts";

// Local runtime double. Exercise the installed-module boundary in a real Bun
// process, without loading a user's Pi installation or downloading a package.
const runtime = `
import { existsSync, readFileSync, renameSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
export const createEventBus = () => ({});
export const SettingsManager = { inMemory: () => ({}) };
export class DefaultPackageManager {
  async resolveExtensionSources([dir]) {
    const file = join(dir, 'fixture-entries.json');
    const extensions = existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : [];
    return { extensions: extensions.map(path => ({ path, enabled: true })) };
  }
}
export async function discoverAndLoadExtensions([file], cwd, agentDir) {
  if (cwd !== agentDir || !cwd.endsWith('none')) throw Error('unexpected cwd');
  const runtime = {pendingProviderRegistrations:[], pendingNativeProviderRegistrations:[], listeners:[]};
  const extension = await import(pathToFileURL(file).href);
  await extension.default({
    registerProvider(name, config) {runtime.pendingProviderRegistrations.push({name,config})},
    registerNativeProvider(provider) {runtime.pendingNativeProviderRegistrations.push({provider})},
    on(event, fn) {if(event==='session_start')runtime.listeners.push(fn)},
  });
  return {runtime,extensions:[extension]};
}
export const SessionManager = {inMemory:()=>({})};
export class ModelRegistry {}
export class ExtensionRunner {
  constructor(_extensions, runtime){this.runtime=runtime}
  bindCore(core, context, registry){
    if(context.isProjectTrusted() || core.getAllTools().length) throw Error('unexpected permissions');
    for(const x of this.runtime.pendingProviderRegistrations)registry.registerProvider(x.name,x.config);
    for(const x of this.runtime.pendingNativeProviderRegistrations)registry.registerNativeProvider(x.provider);
  }
  onError(){}
  getUIContext(){return {}}
  setUIContext(ui){this.ui=ui}
  async emit(event){for(const fn of this.runtime.listeners)await fn(event,{ui:this.ui})}
}
export class ModelRuntime {
  static async create({credentials, modelsPath, allowModelNetwork, refreshOnCreate}) {
    if(modelsPath || allowModelNetwork || refreshOnCreate || (await credentials.list()).length)throw Error('bad setup');
    if(existsSync(join(process.env.PI_CODING_AGENT_DIR,'auth.json')))throw Error('unexpected shared credentials');
    const m = new ModelRuntime();m.credentials=credentials;return m;
  }
  providers = new Map();
  registerProvider(id,c){this.providers.set(id,c)}
  registerNativeProvider(c){this.registerProvider(c.id,c)}
  unregisterProvider(id){this.providers.delete(id)}
  getProvider(id){return this.providers.get(id)}
  refreshed = new Map();
  basic = Promise.withResolvers();
  getModels(id){return (this.refreshed.get(id)??this.getProvider(id).models).map(m=>({...m,provider:id,api:'fake'}))}
  getModel(id,name){return this.getModels(id).find(m=>m.id===name)}
  async refresh({providers:[id]}) {
    const account=await this.credentials.read(id);
    if (account.key==='fixture-private-pro') {
      this.refreshed.set(id,[{id:'pro-model'}]);
      await Promise.race([this.basic.promise,Bun.sleep(40)]);
    } else {
      this.refreshed.set(id,[{id:'basic-model'}]);
      this.basic.resolve();
    }
    return {};
  }
  async getAvailable(id){
    const entries=await this.credentials.list();
    if (entries.length!==1 || entries[0].providerId!==id || await this.credentials.read('foreign')) return [{id:'leak'}];
    return this.getModels(id);
  }
  async *streamSimple(model, context, opts) {
    const id=model.provider;
    const one=await this.credentials.read(id);
    const action=context.messages.at(-1)?.content[0]?.text;
    if (action==='edit') {
      await this.credentials.modify(id, c=>({...c,key:'fixture-private-edited'}));
    } else if (action==='drop') await this.credentials.delete(id);
    else if (action==='throw') {
      await this.credentials.modify(id, ()=>{throw Error('fixture-private')});
    } else if (action==='late') {
      setTimeout(async()=>{
        let attempts=0;
        for(const op of [()=>this.credentials.read(id),()=>this.credentials.list(),()=>this.credentials.modify(id,()=>one),()=>this.credentials.delete(id)]){
          try{await op()}catch{attempts++}
        }
        await Bun.write('late.tmp',String(attempts));
        renameSync('late.tmp','late');
      },40);
    }
    for(const op of [()=>this.credentials.modify('foreign',()=>one),()=>this.credentials.delete('foreign')]) {
      let blocked=false;try{await op()}catch{blocked=true}if(!blocked)throw Error('foreign');
    }
    if (action==='edit'||action==='drop') {yield {type:'done',message:{content:[{type:'text',text:'saved'}]}};return}
    if (await this.credentials.read('foreign')) throw Error('fixture-private');
    yield {type:'start',partial:{usage:{input:11,output:0}}};
    yield {type:'text_delta',delta:'from-'};
    await Bun.sleep(5);
    const two=await this.credentials.read(id);
    const kind=one.type==='api_key'?'key':'access';
    if (!two || one[kind]!==two[kind] || !two[kind].startsWith('fixture-private-')) throw Error('fixture-private');
    const text=two[kind].slice('fixture-private-'.length);
    yield {type:'text_delta',delta:text};
    yield {type:'done',reason:'stop',message:{content:[{type:'text',text}],usage:{input:11,output:3}}};
  }
}`;
type PiFixture = "seat-models" | "retry-session";
const extension = (fixture?: PiFixture) => `
import {createEventBus} from '@earendil-works/pi-coding-agent';
export default pi=>{
  let ui, starts=0;
  const auth={oauth:{name:'Local Pi',
    async refresh(stored){return {...stored,access:'fixture-private-fresh',expires:4102444800000}},
    async login({prompt,notify,signal}){
      const region=await prompt({type:'select',message:'Region',options:[{id:'cn',label:'China',description:'Region A'}]});
      const team=await ui.input('Team','blue');
      notify({type:'auth_url',url:'https://login.invalid/auth?state=ok&redirect_uri=https%3A%2F%2Fapp.invalid%2Fdone',instructions:'Choose '+team});
      const code=await prompt({type:'text',message:'Callback'});
      if(code!=='good'||signal.aborted)throw Error('fixture-private');
      return {access:'fixture-private-'+team,refresh:'fixture-private-refresh',expires:4102444800000,region,accountId:team};
    }
  }};
  const models=[{id:'think',reasoning:true,input:['text','image'],contextWindow:100000,maxTokens:8000}, {id:'omit',type:'embedding'}];
  pi.on('session_start',async (e,ctx)=>{
    ui=ctx.ui;
    if(e.reason==='new') {
      if (${fixture === "retry-session"} && starts++===0) throw Error('fixture-private transient session failure');
      models.push({id:'signed'});
    }
  });
  pi.registerProvider('localpi',{name:'Pi demo',models,auth,${fixture === "seat-models" ? "refreshModels:()=>[]," : ""}});
  pi.registerNativeProvider({id:'native',name:'Native',models:[{id:'key'}],auth:{apiKey:true}});
};`;

export function localPi(box: Sandbox, fixture?: PiFixture) {
  for (const [name, source] of [["pi-coding-agent", runtime], ["pi-ai", `export const getSupportedThinkingLevels=()=>['off','low','high'];`]] as const) {
    const dir = join(box.dir, "node_modules", "@earendil-works", name);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, "package.json"), JSON.stringify({ name: `@earendil-works/${name}`, main: "index.js" }));
    writeFileSync(join(dir, "index.js"), source);
  }
  box.plugin("localpi", extension(fixture));
}
