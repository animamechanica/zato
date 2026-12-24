"""Chat media contracts, routing, native output, grant filtering and privacy."""
from base64 import b64encode
import json
from pathlib import Path
import tempfile

from core import ADMIN, CONSOLE, MODELS, PLAN, PREVIEW, call, chat, gateway, issue, request, wait_until
from mock_chat import App, ROUTE, backend

BLOB = b64encode(b"synthetic-private-binary").decode()
IMAGE = dict(type="image_url", image_url=dict(url="data:image/png;base64,"+BLOB, detail="high"))
AUDIO = dict(type="input_audio", input_audio=dict(format="wav", data=BLOB))
VIDEO = dict(type="video_url", video_url=dict(url="data:video/mp4;base64,"+BLOB))
FILE = dict(type="file", file=dict(filename="synthetic-private.pdf", file_data=BLOB))
URL = dict(type="audio_url", audio_url=dict(url="https://media.invalid/sample?signature=synthetic-private"))
OUTPUT = dict(modalities=["text", "audio"], audio=dict(voice="sample", format="wav"))


class Native(App):
    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.server.calls.append(data)
        self.send_response(200)
        audio = dict(data=BLOB * 34000, transcript="ok") if "audio" in data else None
        obj = dict(model=data["model"], object="chat.completion")
        if data.get("stream"):
            self.send_header("Content-Type","text/event-stream")
            self.end_headers()
            obj.update(object="chat.completion.chunk", choices=[dict(delta=dict(audio=dict(data=BLOB)))])
            self.wfile.write(b'data: '+json.dumps(obj).encode()+b'\n\ndata: [DONE]\n\n')
        else:
            self.send_header("Content-Type","application/json")
            self.end_headers()
            obj["choices"] = [dict(message=dict(role="assistant",content="ok",audio=audio))]
            self.wfile.write(json.dumps(obj).encode())


def run(root, a, b):
    with gateway(root, {"a":a,"b":b}) as (data,admin,op,log):
        key = issue(admin,op)["secret"]
        narrow = issue(admin,op,providers=["a"])["secret"]

        def update(node, features, status=200):
            rev = call(admin, ADMIN+"/config", op)["revision"]
            headers = {"If-Match":f'"{rev}"'}
            draft = call(admin, ADMIN+"/discovery", op, dict(action="chat",node=node+"-01",
                         offer=node+".chat",media=features),status,headers)
            if status==200:
                call(admin, ADMIN+"/config/activate",op,draft,headers=headers)
                wait_until(lambda:all(n["state"]=="ready" for n in call(admin,CONSOLE,op)["nodes"]))

        for invalid in [["remote_media"],["input_image","input_image"],["other"],["sse"]]:
            update("a",invalid,400)
        err = call(data,ROUTE,key,chat([IMAGE]),400)
        assert err["error"]["code"]=="media_unsupported" and not a.calls and not b.calls
        update("a",["input_image"])
        update("b",["input_audio","input_video","input_file","output_audio"])
        for row in call(data,MODELS,narrow)["data"]:
            assert row["architecture"]==dict(input_modalities=["text","image"],output_modalities=["text"])
        assert "video" in call(data,MODELS,key)["data"][0]["architecture"]["input_modalities"]
        # Never combine capabilities across different nodes.
        call(data,ROUTE,key,chat([IMAGE,AUDIO]),400)
        call(data,ROUTE,key,chat([URL]),400)
        call(data,ROUTE,narrow,chat([AUDIO]),400)
        update("b",["input_audio","input_video","input_file","input_image","output_audio","remote_media"])
        features=["input_audio","input_video","input_file","input_image","output_audio","remote_media"]
        preview = call(admin,PREVIEW,op,dict(PLAN,key_id=key.split('.')[0],features=features))
        assert preview["selected"]=="b.chat"
        a.calls.clear()
        b.calls.clear()
        parts=[dict(type="text",text="абв"),IMAGE,AUDIO,VIDEO,URL,FILE,
               dict(type="file",file=dict(file_data="data:application/pdf;base64,"+BLOB))]
        args=chat(parts,**OUTPUT)
        result=call(data,ROUTE,key,args)
        assert len(result["choices"][0]["message"]["audio"]["data"])>1048576
        assert b.calls==[dict(args,model="b-internal")] and not a.calls
        latest=call(admin,CONSOLE,op)["requests"][0]
        assert latest["context_chars"]==dict(messages=3,instructions=0)
        conn,res=request(data,ROUTE,key,dict(args,stream=True))
        wire=res.read()
        conn.close()
        assert res.status==200 and BLOB.encode() in wire and wire.endswith(b"[DONE]\n\n")
        for part in [dict(IMAGE,extra=True),dict(IMAGE,image_url=dict(url="file:///tmp/x")),
                     dict(IMAGE,image_url=dict(url="data:video/mp4;base64,"+BLOB)),
                     dict(IMAGE,image_url=dict(url="https://user:pass@media.invalid")),
                     dict(IMAGE,image_url=dict(IMAGE["image_url"],detail="invalid")),
                     dict(AUDIO,input_audio=dict(data="!!!",format="wav")),
                     dict(AUDIO,input_audio=dict(data="A"*16380+"YQ==YQ==",format="wav")),
                     dict(AUDIO,input_audio=dict(data=BLOB,format="unknown")),
                     dict(VIDEO,video_url=dict(url="data:video/mp4;base64,")),
                     dict(FILE,file=dict(file_id="other-tenant")),
                     dict(FILE,file=dict(filename="../other",file_data=BLOB))]:
            call(data,ROUTE,key,chat([part]),400)
        for args in [dict(modalities=["audio"]),dict(audio=OUTPUT["audio"]),
                     dict(modalities=["text","text"]),dict(modalities=["video"]),
                     dict(OUTPUT,audio={"format":"wav"}),dict(modalities=["invalid"])]:
            call(data,ROUTE,key,chat(**args),400)
        for role in ["system","developer","assistant","tool"]:
            call(data,ROUTE,key,chat(messages=[dict(role=role,content=[IMAGE])]),400)
        call(data,ROUTE,key,chat([IMAGE]*70),413)
        assert not a.calls and len(b.calls)==2
        update("b",[])
        call(data,ROUTE,key,chat([AUDIO]),400)
        assert not a.calls
        for output in (json.dumps(call(admin,CONSOLE,op)),log.read_text()):
            assert BLOB not in output and "synthetic-private" not in output


if __name__=="__main__":
    with tempfile.TemporaryDirectory() as work,backend() as a,backend(handler=Native) as b:
        run(Path(work),a,b)
    print("PASS multimodal Chat routing, response audio, SSE, preview, scoped catalog, privacy")
