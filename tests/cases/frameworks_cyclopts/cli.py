import cyclopts
from cyclopts import App

app = App()


# Cyclopts runs the functions that the decorators of an application register.
@app.default
def main(name: str) -> str:
    return name


@app.command
def greet(name: str) -> str:
    return f"hello {name}"


@app.command(name="bye")
def goodbye(name: str) -> str:
    return f"bye {name}"


# The meta application of an application runs before it.
@app.meta.default
def launcher(*tokens: str) -> None:
    app(tokens)


class CustomApp(App):
    pass


tools = CustomApp()
app.command(tools, name="tools")


@tools.command
def clean() -> None:
    return None


def build():
    local = cyclopts.App()

    @local.default
    def local_default() -> None:
        return None

    return local


# Not an application: its decorators register nothing.
class Registry:
    def command(self, function):
        return function


registry = Registry()


@registry.command
def not_a_command() -> None:  # expect: 5 [unused-function]
    return None


# Another method of an application registers nothing.
@app.version_flags
def not_registered() -> None:  # expect: 5 [unused-function]
    return None


if __name__ == "__main__":
    app.meta()
    build()
