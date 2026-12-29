from django.test import TestCase

from blog.models import publish


# The file that `startapp` of Django makes.
class Publishing(TestCase):
    def test_publish(self):
        self.assertEqual(publish(), "published")
