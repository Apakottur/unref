from shapes import often


# A test that pytest finds is a root, and its reads lead back to it.
def test_often():  # unref: reveal  # expect: 5 [revealed-usage]
    assert often(1) == 1
