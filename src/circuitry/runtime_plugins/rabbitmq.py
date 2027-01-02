"""RabbitMQ pub/sub runtime plugin via pika.

Optional dep: ``pika``. Its extra is ``rabbitmq``.

Publishes JSON-encoded lifecycle events to the configured exchange +
routing key. The default exchange is ``""`` (the AMQP default
direct-exchange) with the routing key set to the topic name, which
delivers to the queue with that name. For fan-out / topic-routed
deployments, set ``exchange`` and ``exchange_type`` per-plugin.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from typing import Any

from ..recorders.settings import address_in
from ._pubsub import PubSubBase


class RabbitmqPlugin(PubSubBase):
    name: str = "rabbitmq"
    kind = "rabbitmq"

    def __init__(self) -> None:
        super().__init__()
        self._connection: Any = None
        self._channel: Any = None
        self._exchange: str = ""
        self._exchange_type: str = "direct"

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("pika") is None:
            return False, ["library:pika"]
        return True, []

    def _open_publisher(self, settings: Mapping[str, Any]) -> None:
        import pika  # type: ignore[import-not-found]

        address_in(self.kind, "url", settings["url"])
        params = pika.URLParameters(settings["url"])
        self._connection = pika.BlockingConnection(params)
        self._channel = self._connection.channel()
        self._exchange = settings["exchange"] or ""
        self._exchange_type = settings["exchange_type"]
        if self._exchange:
            self._channel.exchange_declare(
                exchange=self._exchange,
                exchange_type=self._exchange_type,
                durable=settings["durable"],
            )
        else:
            # Default exchange routes by queue name = topic.
            self._channel.queue_declare(
                queue=self._topic,
                durable=settings["durable"],
            )

    def _publish(self, topic: str, payload: bytes) -> None:
        # When using the default exchange, the routing key IS the
        # destination queue name; otherwise the routing key is the
        # topic and the exchange routes to bound queues.
        self._channel.basic_publish(
            exchange=self._exchange,
            routing_key=topic,
            body=payload,
        )

    def _close_publisher(self) -> None:
        try:
            if self._channel is not None and not self._channel.is_closed:
                self._channel.close()
        except Exception:
            pass
        try:
            if self._connection is not None and self._connection.is_open:
                self._connection.close()
        except Exception:
            pass
        self._channel = None
        self._connection = None


def plugin() -> RabbitmqPlugin:
    return RabbitmqPlugin()
