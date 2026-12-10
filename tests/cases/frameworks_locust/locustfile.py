from locust import FastHttpUser, HttpUser, SequentialTaskSet, TaskSet, User, between, events, task
from locust.user.task import task as user_task


class Pages(TaskSet):
    @task
    def homepage(self):
        self.client.get("/")

    def on_start(self):
        self.client.post("/login")

    def unused_method(self):  # expect: 9 [unused-method]
        return None


# Locust runs every subclass of `User`, and reads its options.
class WebsiteUser(HttpUser):
    tasks = [Pages]
    wait_time = between(1, 3)
    host = "https://example.com"
    unused_attribute = 1  # expect: 5 [unused-attribute]


class ApiUser(FastHttpUser):
    wait_time = between(1, 3)
    network_timeout = 10.0

    @task(3)
    def list_items(self):
        self.client.get("/items")

    @user_task
    def show_item(self):
        self.client.get("/items/1")

    def on_stop(self):
        self.client.post("/logout")


class BaseUser(User):
    abstract = True

    @task
    def ping(self):
        return None


class SubUser(BaseUser):
    weight = 2


# Not referenced by any user.
class Checkout(SequentialTaskSet):  # expect: 7 [unused-class]
    @task
    def pay(self):
        return None


# Locust calls the listeners of its events.
@events.test_start.add_listener
def on_test_start(environment, **kwargs):
    return environment


# Not a user: Locust does not run it.
class Report:  # expect: 7 [unused-class]
    def on_start(self):  # expect: 9 [unused-method] transitive
        return None


# `task` registers only methods.
@task
def loose_task(user):  # expect: 5 [unused-function]
    return user
