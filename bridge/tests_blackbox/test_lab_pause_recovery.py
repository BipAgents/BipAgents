"""More B1 black-box cases. Real model boundary and process restarts."""
from pathlib import Path
import concurrent.futures
import json
import sqlite3
import threading
import time
from functools import partial
from types import SimpleNamespace
import pytest
from bbkit.common import AUTH, tasks
from bbkit.mcp import call, text_of
from bbkit.servers import wait_until
from test_lab_delivery import start
from test_lab_automations import pilot, phase
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page

@pytest.mark.parametrize("kind", ["stale", "unmarked", "stop", "same"])
def test_late_task(bridges,kind):
    busy, release=threading.Event(),threading.Event()
    calls=[]
    def answer(body):
        if not body.get("stream"):
            return {"content":"Trajet"}
        calls.append(1)
        if len(calls)==2:
            busy.set()
            assert release.wait(25)
            return {"content":"Résultat à protéger 4209"}
        return {"content":"Rendu 4209" if len(calls)>2 else "Bonjour."}
    fake=MockOpenAI(answer).start()
    try:
        b,root,tip=start(bridges,fake)
        initial=len(journal(b))
        res=call(b,"start_task",{"title":"Train","instructions":"Trouve le train."},session=tip)
        assert not res["isError"],text_of(res)
        assert busy.wait(15)
        phase(b,"maintenance")
        if kind=="stop":
            res=call(b,"stop_task",{"id":tasks(b)[0]["id"]},session=tip)
            assert not res["isError"] and "stopped" in text_of(res),text_of(res)
        release.set()
        assert wait_until(lambda: tasks(b)[0]["state"]=="done",timeout=20),tasks(b)
        job,=tasks(b)
        assert job["lab_generation"]==0
        if kind=="stop":
            assert job["reason"]=="stopped"
        else:
            assert job["hand_back_due"] and not job.get("handed_back")
        assert len(calls)==2
        b.stop()
        if kind in ("stale","unmarked"):
            if kind=="unmarked":
                del job["lab_generation"]
                (b.state_dir/"jobs"/(job["id"]+".json")).write_text(json.dumps(job))
            with sqlite3.connect(Path(b.config["hermes"]["home"])/"profiles/wellness/state.db") as db:
                db.execute("CREATE TABLE IF NOT EXISTS lab_migration(singleton INTEGER PRIMARY KEY,phase TEXT,generation INTEGER,dirty INTEGER)")
                db.execute("INSERT OR REPLACE INTO lab_migration VALUES(1,'active',1,1)")
            with b.db() as db:
                db.execute("UPDATE lab_migration SET generation=1")
        phase(b,"active")
        b.start(write=False)
        for i in range(2):
            time.sleep(11)
            expected=int(kind=="same")
            with b.db() as db:
                rows=db.execute("SELECT generation,phase FROM lab_deliveries").fetchall()
                assert not db.execute("SELECT * FROM outbox").fetchall()
            replies=[m for m in page(b,root)["items"] if m.get("text")=="Rendu 4209"]
            print("EDGE",kind,i,len(calls),rows,len(replies),len(journal(b))-initial)
            assert len(calls)==2+expected
            assert rows==[(0,"published")]*expected
            assert len(replies)==len(journal(b))-initial==expected
            if i==0: b.restart()
    finally:
        release.set()
        fake.stop()

def test_paused_neighbor_parallel_attempts(bridges):
    busy,release=threading.Event(),threading.Event()
    calls=[[],[]]
    def answer(index):
        def respond(body):
            if body.get("stream"):
                calls[index].append(1)
                if index==1:
                    busy.set()
                    assert release.wait(25)
            return {"content":f"Point du voisin {index}"}
        return respond
    models=[MockOpenAI(answer(i)).start() for i in range(2)]
    try:
        bb=[]
        for i,model in enumerate(models):
            owner=SimpleNamespace(new=partial(bridges.new,name=f"account-{i}"))
            b=_setup_rust_bridge(owner,model.url)
            pilot(b)
            r=b.post("/v1/agents/wellness/routines",headers=AUTH,
                json={"name":"Point","schedule":"every 24h","prompt":"Fais le point"})
            assert r.status_code==200,r.text
            bb.append((b,"/v1/routines/"+r.json()["job"]["id"]+"/run"))
        assert bb[0][0].db_path != bb[1][0].db_path
        phase(bb[0][0],"checking")
        def attempt(i):
            b,path=bb[i]
            return b.post(path,headers=AUTH).status_code
        with concurrent.futures.ThreadPoolExecutor(8) as pool:
            codes=list(pool.map(attempt,[0,1]*6))
        assert codes[::2]==[423]*6 and codes[1::2]==[200]*6 and busy.wait(10),codes
        time.sleep(2)
        assert [len(c) for c in calls]==[0,1]
        release.set()
        assert wait_until(lambda:len(journal(bb[1][0]))==1,timeout=20)
        phase(bb[0][0],"active")
        assert attempt(0)==200
        assert wait_until(lambda:len(journal(bb[0][0]))==1,timeout=20)
        for i,(b,_) in enumerate(bb):
            b.restart()
            time.sleep(6)
            with b.db() as db:
                assert db.execute("SELECT text FROM outbox").fetchall()==[(f"Point du voisin {i}",)]
                assert db.execute("SELECT phase FROM lab_deliveries").fetchall()==[("published",)]
            assert len(journal(b))==len(calls[i])==1
        print("EDGE parallel neighbor",codes)
    finally:
        release.set()
        for model in models: model.stop()
