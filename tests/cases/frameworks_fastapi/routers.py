from fastapi import APIRouter
from fastapi.routing import APIRouter as RoutingAPIRouter


class AdminRouter(APIRouter):
    pass


router = APIRouter()
admin = AdminRouter(prefix="/admin")
internal = RoutingAPIRouter()


# FastAPI calls the functions that the decorators of a router register.
@router.get("/items")
def list_items():
    return []


@router.api_route("/items", methods=["PUT"])
def replace_items():
    return []


@router.websocket("/live")
async def live(websocket):
    await websocket.accept()


# An instance of a subclass of `APIRouter`.
@admin.delete("/items/{item_id}")
def delete_item(item_id: int):
    return item_id


@internal.post("/sync")
def sync():
    return None


# A method of a route class, which FastAPI registers when the class is defined, so the class is used.
class Health:
    @router.head("/health")
    def check(self):
        return None

    def unused(self):  # expect: 9 [unused-method]
        return None


def controller(registered):
    return lambda cls: cls


@controller(router)
class About:
    @router.get("/about")
    def get_info(self):
        return {}


# A class whose methods have decorators that register nothing.
class Plain:  # expect: 7 [unused-class]
    @staticmethod
    def get_info():  # expect: 9 [unused-method] transitive
        return {}


# `self` in a method of a subclass of `APIRouter` is a router.
class GraphQLRouter(APIRouter):
    def __init__(self, path):
        super().__init__()

        @self.get(path)
        async def handle_get():
            return "ok"


class NotARouter:
    def __init__(self, path):
        @self.get(path)
        def not_a_route():  # expect: 13 [unused-function]
            return None

    def get(self, path):
        return lambda function: function
