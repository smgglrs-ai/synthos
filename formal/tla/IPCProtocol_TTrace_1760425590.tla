---- MODULE IPCProtocol_TTrace_1760425590 ----
EXTENDS Sequences, TLCExt, IPCProtocol_TEConstants, Toolbox, Naturals, TLC, IPCProtocol

_expression ==
    LET IPCProtocol_TEExpression == INSTANCE IPCProtocol_TEExpression
    IN IPCProtocol_TEExpression!expression
----

_trace ==
    LET IPCProtocol_TETrace == INSTANCE IPCProtocol_TETrace
    IN IPCProtocol_TETrace!trace
----

_inv ==
    ~(
        TLCGet("level") = Len(_TETrace)
        /\
        capabilities = ((p1 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE) @@ p2 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE) @@ p3 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE)))
        /\
        processState = ((p1 :> "Running" @@ p2 :> "Running" @@ p3 :> "Running"))
        /\
        messageQueues = ((p1 :> <<1>> @@ p2 :> <<>> @@ p3 :> <<>>))
    )
----

_init ==
    /\ messageQueues = _TETrace[1].messageQueues
    /\ processState = _TETrace[1].processState
    /\ capabilities = _TETrace[1].capabilities
----

_next ==
    /\ \E i,j \in DOMAIN _TETrace:
        /\ \/ /\ j = i + 1
              /\ i = TLCGet("level")
        /\ messageQueues  = _TETrace[i].messageQueues
        /\ messageQueues' = _TETrace[j].messageQueues
        /\ processState  = _TETrace[i].processState
        /\ processState' = _TETrace[j].processState
        /\ capabilities  = _TETrace[i].capabilities
        /\ capabilities' = _TETrace[j].capabilities

\* Uncomment the ASSUME below to write the states of the error trace
\* to the given file in Json format. Note that you can pass any tuple
\* to `JsonSerialize`. For example, a sub-sequence of _TETrace.
    \* ASSUME
    \*     LET J == INSTANCE Json
    \*         IN J!JsonSerialize("IPCProtocol_TTrace_1760425590.json", _TETrace)

=============================================================================

 Note that you can extract this module `IPCProtocol_TEExpression`
  to a dedicated file to reuse `expression` (the module in the 
  dedicated `IPCProtocol_TEExpression.tla` file takes precedence 
  over the module `IPCProtocol_TEExpression` below).

---- MODULE IPCProtocol_TEExpression ----
EXTENDS Sequences, TLCExt, IPCProtocol_TEConstants, Toolbox, Naturals, TLC, IPCProtocol

expression == 
    [
        \* To hide variables of the `IPCProtocol` spec from the error trace,
        \* remove the variables below.  The trace will be written in the order
        \* of the fields of this record.
        messageQueues |-> messageQueues
        ,processState |-> processState
        ,capabilities |-> capabilities
        
        \* Put additional constant-, state-, and action-level expressions here:
        \* ,_stateNumber |-> _TEPosition
        \* ,_messageQueuesUnchanged |-> messageQueues = messageQueues'
        
        \* Format the `messageQueues` variable as Json value.
        \* ,_messageQueuesJson |->
        \*     LET J == INSTANCE Json
        \*     IN J!ToJson(messageQueues)
        
        \* Lastly, you may build expressions over arbitrary sets of states by
        \* leveraging the _TETrace operator.  For example, this is how to
        \* count the number of times a spec variable changed up to the current
        \* state in the trace.
        \* ,_messageQueuesModCount |->
        \*     LET F[s \in DOMAIN _TETrace] ==
        \*         IF s = 1 THEN 0
        \*         ELSE IF _TETrace[s].messageQueues # _TETrace[s-1].messageQueues
        \*             THEN 1 + F[s-1] ELSE F[s-1]
        \*     IN F[_TEPosition - 1]
    ]

=============================================================================



Parsing and semantic processing can take forever if the trace below is long.
 In this case, it is advised to uncomment the module below to deserialize the
 trace from a generated binary file.

\*
\*---- MODULE IPCProtocol_TETrace ----
\*EXTENDS IOUtils, IPCProtocol_TEConstants, TLC, IPCProtocol
\*
\*trace == IODeserialize("IPCProtocol_TTrace_1760425590.bin", TRUE)
\*
\*=============================================================================
\*

---- MODULE IPCProtocol_TETrace ----
EXTENDS IPCProtocol_TEConstants, TLC, IPCProtocol

trace == 
    <<
    ([capabilities |-> (p1 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE) @@ p2 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE) @@ p3 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE)),processState |-> (p1 :> "Running" @@ p2 :> "Running" @@ p3 :> "Running"),messageQueues |-> (p1 :> <<>> @@ p2 :> <<>> @@ p3 :> <<>>)]),
    ([capabilities |-> (p1 :> (p1 :> TRUE @@ p2 :> FALSE @@ p3 :> FALSE) @@ p2 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE) @@ p3 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE)),processState |-> (p1 :> "Running" @@ p2 :> "Running" @@ p3 :> "Running"),messageQueues |-> (p1 :> <<>> @@ p2 :> <<>> @@ p3 :> <<>>)]),
    ([capabilities |-> (p1 :> (p1 :> TRUE @@ p2 :> FALSE @@ p3 :> FALSE) @@ p2 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE) @@ p3 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE)),processState |-> (p1 :> "Running" @@ p2 :> "Running" @@ p3 :> "Running"),messageQueues |-> (p1 :> <<1>> @@ p2 :> <<>> @@ p3 :> <<>>)]),
    ([capabilities |-> (p1 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE) @@ p2 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE) @@ p3 :> (p1 :> FALSE @@ p2 :> FALSE @@ p3 :> FALSE)),processState |-> (p1 :> "Running" @@ p2 :> "Running" @@ p3 :> "Running"),messageQueues |-> (p1 :> <<1>> @@ p2 :> <<>> @@ p3 :> <<>>)])
    >>
----


=============================================================================

---- MODULE IPCProtocol_TEConstants ----
EXTENDS IPCProtocol

CONSTANTS p1, p2, p3

=============================================================================

---- CONFIG IPCProtocol_TTrace_1760425590 ----
CONSTANTS
    Process = { p1 , p2 , p3 }
    MaxQueueSize = 3
    MaxMessageValue = 5
    p1 = p1
    p2 = p2
    p3 = p3

INVARIANT
    _inv

CHECK_DEADLOCK
    \* CHECK_DEADLOCK off because of PROPERTY or INVARIANT above.
    FALSE

INIT
    _init

NEXT
    _next

CONSTANT
    _TETrace <- _trace

ALIAS
    _expression
=============================================================================
\* Generated on Tue Oct 14 09:06:31 CEST 2025