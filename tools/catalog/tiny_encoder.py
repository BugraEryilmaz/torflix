"""Make crates/catalog/tests/tiny-encoder: a BERT of made-up weights, and what
the plain equations make of one text, which the Rust encoder must match.

    python tiny_encoder.py FOLDER
"""
import json,sys,os
import numpy as np, torch
from safetensors.torch import save_file
torch.manual_seed(5)
d,h,w,l=8,2,16,2
vocab=["[PAD]","[UNK]","[CLS]","[SEP]","a","chemist","##ry","teacher",",","dark","village","secret","##s"]
t={}
def r(*s): return torch.randn(*s)*0.4
t["embeddings.word_embeddings.weight"]=r(len(vocab),d)
t["embeddings.position_embeddings.weight"]=r(512,d)
t["embeddings.token_type_embeddings.weight"]=r(2,d)
def lin(n,o,i): t[n+".weight"]=r(o,i); t[n+".bias"]=r(o)
def nrm(n): t[n+".weight"]=1+r(d); t[n+".bias"]=r(d)
nrm("embeddings.LayerNorm")
for i in range(l):
    p=f"encoder.layer.{i}."
    for q in("query","key","value"): lin(p+"attention.self."+q,d,d)
    lin(p+"attention.output.dense",d,d); nrm(p+"attention.output.LayerNorm")
    lin(p+"intermediate.dense",w,d); lin(p+"output.dense",d,w); nrm(p+"output.LayerNorm")
F=torch.nn.functional
def norm(n,x): return F.layer_norm(x,(d,),t[n+".weight"],t[n+".bias"],1e-12)
def L(n,x): return F.linear(x,t[n+".weight"],t[n+".bias"])
def run(ids,first):
    n=len(ids)
    x=t["embeddings.word_embeddings.weight"][ids]+t["embeddings.position_embeddings.weight"][:n]+t["embeddings.token_type_embeddings.weight"][0]
    x=norm("embeddings.LayerNorm",x)
    for i in range(l):
        p=f"encoder.layer.{i}."
        q,k,v=(L(p+"attention.self."+z,x).view(n,h,d//h).transpose(0,1) for z in("query","key","value"))
        a=F.scaled_dot_product_attention(q,k,v).transpose(0,1).reshape(n,d)
        x=norm(p+"attention.output.LayerNorm",x+L(p+"attention.output.dense",a))
        x=norm(p+"output.LayerNorm",x+L(p+"output.dense",F.gelu(L(p+"intermediate.dense",x))))
    o=x[0] if first else x.mean(0)
    return F.normalize(o,dim=0)
ids=[2,4,5,6,7,8,9,10,11,12,3]   # "A chemistry teacher, dark village secrets"
out=sys.argv[1]; os.makedirs(out,exist_ok=True)
save_file(t,out+"/model.safetensors")
open(out+"/vocab.txt","w",newline="\n").write("\n".join(vocab)+"\n")
json.dump(dict(hidden_size=d,intermediate_size=w,num_attention_heads=h,num_hidden_layers=l,layer_norm_eps=1e-12),open(out+"/config.json","w"))
print([round(float(v),5) for v in run(ids,True)]); print([round(float(v),5) for v in run(ids,False)])
