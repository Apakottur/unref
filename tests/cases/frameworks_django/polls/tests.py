import unittest

from django.test import modify_settings, override_settings


@override_settings(EMAIL_BACKEND="polls.middleware.MailBackend")
@modify_settings(MIDDLEWARE={"append": "polls.middleware.Extra"})
class MailTests(unittest.TestCase):
    def test_send(self):
        pass
