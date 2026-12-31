/*
 * AccordCode headless-only JACK unavailability shim.
 * SPDX-License-Identifier: MIT
 *
 * Independent implementation of only the C ABI symbols imported by QEMU
 * 11.1.4's optional JACK backend. ABI declarations were checked against the
 * public JACK 1.9.22 C headers. This is NOT JACK and does not provide audio.
 * No client can be created. Every operation requiring a client fails.
 * No external runtime symbols or libc functions are called.
 */
#define EXPORT __attribute__((visibility("default")))
typedef struct _jack_client jack_client_t;
typedef struct _jack_port jack_port_t;
typedef unsigned int jack_options_t;
typedef unsigned int jack_status_t;
typedef unsigned int jack_nframes_t;
typedef unsigned int jack_port_id_t;
typedef int (*JackProcessCallback)(jack_nframes_t,void *);
typedef int (*JackXRunCallback)(void *);
typedef void (*JackPortRegistrationCallback)(jack_port_id_t,int,void *);
typedef void (*JackShutdownCallback)(void *);
/* pthread_t* and const pthread_attr_t* are pointers on both supported ABIs;
 * no thread callback is ever invoked by this unavailability shim. */
typedef int (*jack_thread_creator_t)(void *,const void *,void *(*)(void *),void *);

EXPORT jack_client_t *jack_client_open(const char *name,jack_options_t options,jack_status_t *status,...){
    (void)name;(void)options;
    if(status)*status=0x01u | 0x10u; /* JackFailure | JackServerFailed */
    return (jack_client_t *)0;
}
EXPORT int jack_client_close(jack_client_t *c){(void)c;return -1;}
EXPORT int jack_client_name_size(void){return 64;}
EXPORT int jack_activate(jack_client_t *c){(void)c;return -1;}
EXPORT int jack_deactivate(jack_client_t *c){(void)c;return -1;}
EXPORT int jack_connect(jack_client_t *c,const char *a,const char *b){(void)c;(void)a;(void)b;return -1;}
EXPORT jack_nframes_t jack_get_buffer_size(jack_client_t *c){(void)c;return 0;}
EXPORT jack_nframes_t jack_get_sample_rate(jack_client_t *c){(void)c;return 0;}
EXPORT char *jack_get_client_name(jack_client_t *c){(void)c;return (char *)0;}
EXPORT const char **jack_get_ports(jack_client_t *c,const char *name,const char *type,unsigned long flags){(void)c;(void)name;(void)type;(void)flags;return (const char **)0;}
EXPORT void jack_on_shutdown(jack_client_t *c,JackShutdownCallback f,void *a){(void)c;(void)f;(void)a;}
EXPORT int jack_port_connected_to(const jack_port_t *p,const char *name){(void)p;(void)name;return 0;}
EXPORT void *jack_port_get_buffer(jack_port_t *p,jack_nframes_t n){(void)p;(void)n;return (void *)0;}
EXPORT const char *jack_port_name(const jack_port_t *p){(void)p;return (const char *)0;}
EXPORT jack_port_t *jack_port_register(jack_client_t *c,const char *name,const char *type,unsigned long flags,unsigned long sz){(void)c;(void)name;(void)type;(void)flags;(void)sz;return (jack_port_t *)0;}
EXPORT void jack_set_error_function(void (*f)(const char *)){(void)f;}
EXPORT void jack_set_info_function(void (*f)(const char *)){(void)f;}
EXPORT int jack_set_port_registration_callback(jack_client_t *c,JackPortRegistrationCallback f,void *a){(void)c;(void)f;(void)a;return -1;}
EXPORT int jack_set_process_callback(jack_client_t *c,JackProcessCallback f,void *a){(void)c;(void)f;(void)a;return -1;}
EXPORT void jack_set_thread_creator(jack_thread_creator_t c){(void)c;}
EXPORT int jack_set_xrun_callback(jack_client_t *c,JackXRunCallback f,void *a){(void)c;(void)f;(void)a;return -1;}
