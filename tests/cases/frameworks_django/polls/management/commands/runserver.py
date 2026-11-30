from django.core.management.commands import runserver


# `manage.py` runs the class named `Command` of a module of commands whatever its base, such as a
# built-in command, and calls its `handle`.
class Command(runserver.Command):
    help = "Runs the server"

    def add_arguments(self, parser):
        super().add_arguments(parser)

    def handle(self, *args, **options):
        super().handle(*args, **options)

    def unused_method(self):  # expect: 9 [unused-method]
        pass


# Only the class named `Command` is a command.
class Helper(runserver.Command):  # expect: 7 [unused-class]
    pass
