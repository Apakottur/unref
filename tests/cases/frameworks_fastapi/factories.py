from fastapi import APIRouter, FastAPI


# A function at the top level that returns an application or a router is a factory.
def create_api_app() -> FastAPI:
    api_app = FastAPI()
    api_app.title = "API"
    return api_app


def make_router():
    return APIRouter()


# A function that makes an application without returning it is not a factory.
def serve():
    app = FastAPI()
    return app.title


api = create_api_app()


@api.get("/")
def module_route():
    return {}


def build():
    app = create_api_app()
    router = make_router()

    @app.get("/health")
    def health():
        return {}

    @router.post("/items")
    def create_item():
        return {}

    title = serve()

    @title.get("/")
    def not_a_route():  # expect: 9 [unused-function]
        return None

    return app, router


class Registry:
    def get(self, path):
        return lambda function: function


# A parameter annotated as an application or a router.
def expose(app: FastAPI, router: APIRouter, registry: Registry):
    @app.get("/metrics")
    def metrics():
        return {}

    @router.delete("/items")
    def delete_items():
        return None

    @registry.get("/")
    def not_a_route_either():  # expect: 9 [unused-function]
        return None
