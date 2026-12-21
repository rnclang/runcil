# Runcil reference

<a id="d-main_2Ercl"></a>
## main.rcl

Print the address of a service.

`runcil run main.rcl [options] [--] <host-name>`

| Name | Option | Type | Passing | Default | Description |
| --- | --- | --- | --- | --- | --- |
| <a id="d-main_2Ercl--param--hostName"></a>`hostName` | `--host-name` | `string` | required, positional | — | Host name without a port. |
| <a id="d-main_2Ercl--param--port"></a>`port` | `--port` | `int` | optional | `443` | TCP port. |

Returns `string`.

Imports `lib.rcl` as `lib`. See [`lib.address`](#d-lib_2Ercl--template--address).

<a id="d-lib_2Ercl--template--address"></a>
## lib.rcl / address

Format a host and port.

| Name | Option | Type | Passing | Default | Description |
| --- | --- | --- | --- | --- | --- |
| <a id="d-lib_2Ercl--template--address--param--host"></a>`host` | — | `string` | required | — | Server name. |
| <a id="d-lib_2Ercl--template--address--param--port"></a>`port` | — | `int` | required | — | Service port. |

Returns `string`.
