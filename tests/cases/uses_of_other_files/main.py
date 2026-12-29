import json

import bridge
from library import Session
from library import Child, Options, chosen
from library import target as run_target

chosen()
run_target()
Child().run()
json.dumps(Child().size)
json.dumps(Options(name=""))
json.dumps(bridge, Session().close())
