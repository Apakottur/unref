# Outer.value reads only the outer attribute, though the inner one appears first.
# An unknown receiver reaches both run methods. The revealed chain must keep the same
# choice between the two paths to shared when class order differs from definition order.
class Outer:
    class Inner:
        value = 1  # expect: 9 [unused-attribute]

        def run(self):
            return shared()

    value = 2

    def run(self):
        return shared()


def shared():
    return result()


def result():  # unref: reveal  # expect: 5 [revealed-usage]
    return 3


def invoke(obj):
    return obj.run()


Outer.Inner, Outer.value
invoke(Outer())
