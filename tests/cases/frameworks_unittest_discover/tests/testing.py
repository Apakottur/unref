from blog.models import archive  # expect: 1 [unused-module]


# The name matches, but there is no test in the file.
class Archive:  # expect: 7 [unused-class] transitive
    def test_archive(self):  # expect: 9 [unused-method] transitive
        return archive()
