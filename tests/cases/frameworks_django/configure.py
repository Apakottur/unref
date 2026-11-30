from django.conf import settings

from polls.registry import registry

settings.configure(TEST_RUNNER="polls.middleware.Runner")
registry.configure(BACKEND="polls.middleware.OtherConfigure")
