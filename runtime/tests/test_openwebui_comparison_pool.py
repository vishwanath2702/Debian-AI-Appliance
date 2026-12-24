import ast, asyncio, re, unittest, logging
from pathlib import Path
from types import SimpleNamespace

src = Path(__file__).resolve().parents[2]/'payload/patches/open-webui/v0.13.5/patched-utils.py'
tree = ast.parse(src.read_text())
tree.body = [n for n in tree.body if getattr(n,'name','') in
             ('daia_comparison','daia_balance','query_collection_with_hybrid_search','get_embedding_function')]
exec(compile('from __future__ import annotations\n'+ast.unparse(tree),str(src),'exec'))

class ComparisonPool(unittest.IsolatedAsyncioTestCase):
    def test_comparison_instructions(self):
        names = ['red oak', 'blue pine', 'gold elm']
        q = 'Compare Red Oak, Blue Pine and Gold Elm'
        self.assertEqual(daia_comparison(q + '. Use "NOT SPECIFIED" if unavailable.', 6), names)
        self.assertEqual(daia_comparison(q + '. Use Current Transfer Code.', 6), names)
        self.assertEqual(daia_comparison('Create a comparison table for:\n- Red Oak\n- Blue Pine\n- Gold Elm\nFor each provide Current Transfer Code', 6), names)
        self.assertEqual(daia_comparison('Compare "red oak" and "blue pine". Return "N/A".', 6), names[:2])
        self.assertFalse(daia_comparison(q, 2))

    def test_selection(self):
        q = 'Compare Red Oak, Blue Pine and Gold Elm. Current and superseded.'
        names = daia_comparison(q, 6)
        self.assertEqual(len(names), 3)
        self.assertFalse(daia_comparison('Summarize Red Oak and Gold Elm', 6))
        parts = [dict(documents=[[n+' '+x for x in ('ARCHIVE','CURRENT','SUPERSEDED')]],
                      distances=[[3,2,1]], metadatas=[[{},dict(id=n),dict(id=n)]]) for n in names]
        out = daia_balance(q,names,parts,6)
        self.assertEqual(out['distances'][0],[2]*3+[1]*3)
        self.assertEqual([x['id'] for x in out['metadatas'][0]],names*2)
        parts[0] = None
        self.assertIsNone(daia_balance(q,names,parts,6))

    async def test_route(self):
        async def fake(collection_name,query,**kwargs):
            return dict(documents=[[query]],distances=[[1]],metadatas=[[{}]])
        globals().update(_supports_native_hybrid_search=lambda:True,query_doc_with_native_hybrid_search=fake)
        out = await query_collection_with_hybrid_search({'file-x'},['Compare Red Oak and Gold Elm'],None,6,None,10,0,.5)
        self.assertEqual(out['documents'],[['red oak','gold elm']])

    async def test_sessions(self):
        used, closed = [], []
        class Session:
            def __init__(self,**kw): pass
            async def __aenter__(self): return self
            async def __aexit__(self,*args): closed.append(self)
        async def send(text,session,**kw):
            used.append(session)
            if -1 in text: raise ValueError()
            return text
        globals().update(generate_embeddings=send, log=logging.getLogger(), AIOHTTP_CLIENT_TIMEOUT=30,
            aiohttp=SimpleNamespace(ClientSession=Session, ClientTimeout=dict, DummyCookieJar=dict))
        f = get_embedding_function('ollama','model',None,'url','',16,concurrent_requests=2)
        data = list(range(81))
        self.assertEqual(await f(data),data)
        self.assertEqual(len(closed),1)
        self.assertEqual(used,closed*6)
        with self.assertRaises(ValueError):
            await f([-1]+data)
        self.assertEqual(len(closed),2)
        self.assertIsNot(closed[0],closed[1])
